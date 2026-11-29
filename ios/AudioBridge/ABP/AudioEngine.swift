import Foundation
import AVFoundation
import AudioToolbox

/// 48 kHz stereo playback driven by a lock-free ring.
///
/// The AVAudioSourceNode render block only calls the C ring read; it never
/// locks, allocates, decodes, or touches Swift reference types. All session and
/// engine mutations run on a private serial queue.
final class ABPAudioEngine {
    private let ring: OpaquePointer?
    private let controlQueue = DispatchQueue(label: "dev.audiobridge.audio.control")
    private let format: AVAudioFormat

    private var engine = AVAudioEngine()
    private var sourceNode: AVAudioSourceNode?
    private var isRunning = false
    private var observers: [NSObjectProtocol] = []

    /// Called (on the control queue) after an interruption, route change, or
    /// media-services reset so the client can discard its offset estimate.
    var onTimingInvalidated: (() -> Void)?
    /// Called when the audio session lost media services; the client should
    /// rebuild its transport and re-handshake.
    var onMediaServicesReset: (() -> Void)?

    init() {
        ring = ABRingBufferCreate(65_536) // ~1.36 s of 48 kHz frames
        format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
        registerNotifications()
    }

    deinit {
        // Stop the render callback before the ring backing store is freed.
        engine.stop()
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
        if let ring {
            ABRingBufferDestroy(ring)
        }
    }

    // MARK: - Public API (any thread)

    func start() {
        controlQueue.async { [weak self] in
            self?.startLocked()
        }
    }

    func stop() {
        controlQueue.async { [weak self] in
            guard let self else { return }
            self.isRunning = false
            self.engine.stop()
            try? AVAudioSession.sharedInstance().setActive(false,
                                                          options: .notifyOthersOnDeactivation)
        }
    }

    /// Drops queued PCM and restarts playback cleanly.
    ///
    /// Call on the ring's sole producer queue — the network queue in
    /// `ABPClient`, which also serializes every `write(pcm:frames:)`. That
    /// queue is suspended here before returning, so no producer can enter the
    /// write path while the control queue stops the render callback, resets
    /// the indices, and clears the flag. The render callback only reads.
    func resetRing() {
        guard let ring else { return }
        ABRingBufferSetSuspended(ring, true)
        controlQueue.async { [weak self] in
            guard let self, let ring = self.ring else { return }
            let wasRunning = self.isRunning
            if wasRunning {
                self.engine.pause()
            }
            ABRingBufferReset(ring)
            if wasRunning {
                do {
                    try self.engine.start()
                } catch {
                    self.isRunning = false
                }
            }
            ABRingBufferSetSuspended(ring, false)
        }
    }

    func setVolume(_ volume: Float) {
        let clamped = min(1, max(0, volume))
        controlQueue.async { [weak self] in
            self?.engine.mainMixerNode.outputVolume = clamped
        }
    }

    /// Called from the network queue with interleaved stereo float frames.
    /// That queue is the ring's only producer; `resetRing()` must run there too.
    func write(pcm: UnsafePointer<Float>, frames: Int) {
        guard let ring, frames > 0 else { return }
        _ = ABRingBufferWriteInterleaved(ring, pcm, UInt32(frames))
    }

    var availableFrames: Int {
        guard let ring else { return 0 }
        return Int(ABRingBufferAvailable(ring))
    }

    // MARK: - Engine

    private func startLocked() {
        guard !isRunning else { return }
        configureSession()
        buildEngineIfNeeded()
        engine.prepare()
        do {
            try engine.start()
            isRunning = true
        } catch {
            isRunning = false
        }
    }

    private func configureSession() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
            try session.setPreferredSampleRate(48_000)
            try session.setPreferredIOBufferDuration(0.005)
            try session.setActive(true)
        } catch {
            // The engine may still start; surface nothing token-related.
        }
    }

    private func buildEngineIfNeeded() {
        guard sourceNode == nil else { return }

        let ringPointer = ring
        let node = AVAudioSourceNode(format: format) { isSilence, _, frameCount, outputData in
            guard let ringPointer else {
                isSilence.pointee = ObjCBool(true)
                return noErr
            }
            let buffers = UnsafeMutableAudioBufferListPointer(outputData)
            let frames = Int(frameCount)
            guard buffers.count >= 2,
                  let left = buffers[0].mData?.assumingMemoryBound(to: Float.self),
                  let right = buffers[1].mData?.assumingMemoryBound(to: Float.self) else {
                isSilence.pointee = ObjCBool(true)
                for buffer in buffers {
                    if let data = buffer.mData {
                        _ = memset(data, 0, Int(buffer.mDataByteSize))
                    }
                }
                return noErr
            }
            let read = ABRingBufferReadPlanar(ringPointer, left, right, UInt32(frames))
            isSilence.pointee = ObjCBool(read == 0)
            return noErr
        }

        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        sourceNode = node
    }

    private func rebuildEngine() {
        engine.stop()
        engine = AVAudioEngine()
        sourceNode = nil
        buildEngineIfNeeded()
        engine.prepare()
        do {
            try engine.start()
            isRunning = true
        } catch {
            isRunning = false
        }
    }

    // MARK: - Notifications

    private func registerNotifications() {
        let center = NotificationCenter.default

        observers.append(center.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(),
            queue: nil
        ) { [weak self] note in
            guard let self,
                  let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: raw) else { return }
            switch type {
            case .began:
                self.controlQueue.async {
                    self.isRunning = false
                    self.engine.pause()
                }
            case .ended:
                let rawOptions = note.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
                let options = AVAudioSession.InterruptionOptions(rawValue: rawOptions)
                self.controlQueue.async {
                    if options.contains(.shouldResume) {
                        self.configureSession()
                        self.rebuildEngine()
                    }
                    self.onTimingInvalidated?()
                }
            @unknown default:
                break
            }
        })

        observers.append(center.addObserver(
            forName: AVAudioSession.routeChangeNotification,
            object: AVAudioSession.sharedInstance(),
            queue: nil
        ) { [weak self] note in
            guard let self,
                  let raw = note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt,
                  let reason = AVAudioSession.RouteChangeReason(rawValue: raw) else { return }
            switch reason {
            case .oldDeviceUnavailable, .newDeviceAvailable, .override:
                self.controlQueue.async {
                    if self.isRunning {
                        self.rebuildEngine()
                    }
                    self.onTimingInvalidated?()
                }
            default:
                break
            }
        })

        observers.append(center.addObserver(
            forName: AVAudioSession.mediaServicesWereResetNotification,
            object: AVAudioSession.sharedInstance(),
            queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.controlQueue.async {
                self.configureSession()
                self.rebuildEngine()
                self.onTimingInvalidated?()
                self.onMediaServicesReset?()
            }
        })
    }
}
