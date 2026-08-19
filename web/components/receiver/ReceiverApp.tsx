'use client'

import { useEffect, useRef, useState } from 'react'
import { Unplug } from 'lucide-react'
import { Button } from '@/components/ui/Button'
import { LatencyDisplay } from './LatencyDisplay'
import { VolumeControl } from './VolumeControl'
import { CLOSE_CODES, SignalingClient, type ServerMessage, type SignalingCloseInfo } from '@/lib/ws'
import { createReceiverPeer, startLatencyReport } from '@/lib/webrtc'
import { getState } from '@/lib/api'
import { usePolling } from '@/lib/usePolling'

type Phase = 'idle' | 'connecting' | 'connected' | 'reconnecting' | 'error'

interface ReceiverError {
  title: string
  detail: string
}

type ReconnectReason = 'lost' | 'device-changed'

const BACKOFF_BASE_MS = 1000
const BACKOFF_MAX_MS = 15000
const NEGOTIATION_TIMEOUT_MS = 12000

function shortDeviceName(): string {
  if (typeof navigator === 'undefined') return 'Device'
  const ua = navigator.userAgent
  if (/iPhone|iPad|iPod/.test(ua)) return 'iPhone'
  if (/Android/.test(ua)) return 'Android'
  if (/Windows/.test(ua)) return 'Windows'
  if (/Mac OS X/.test(ua)) return 'Mac'
  if (/Linux/.test(ua)) return 'Linux'
  return 'Device'
}

export function ReceiverApp({ token }: { token: string }) {
  const [phase, setPhase] = useState<Phase>('idle')
  const [error, setError] = useState<ReceiverError | null>(null)
  const [latency, setLatency] = useState<number | null>(null)
  const [volume, setVolume] = useState(1)
  const [deviceName] = useState(() => shortDeviceName())
  const [reconnectReason, setReconnectReason] = useState<ReconnectReason>('lost')

  const { data: serverState, error: serverError } = usePolling(getState, 1000)

  const phaseRef = useRef<Phase>('idle')
  phaseRef.current = phase

  const clientRef = useRef<SignalingClient | null>(null)
  const pcRef = useRef<RTCPeerConnection | null>(null)
  const audioRef = useRef<HTMLAudioElement | null>(null)
  const ptimeRef = useRef(20)
  const volumeRef = useRef(1)
  const draggingRef = useRef(false)
  const pendingCandidatesRef = useRef<RTCIceCandidateInit[]>([])
  const stopLatencyRef = useRef<() => void>(() => undefined)

  const reconnectActiveRef = useRef(false)
  const reconnectAttemptsRef = useRef(0)
  const wasConnectedRef = useRef(false)
  const reconnectTimerRef = useRef<number | null>(null)
  const negotiationTimerRef = useRef<number | null>(null)

  function clearNegotiationTimer() {
    if (negotiationTimerRef.current != null) {
      window.clearTimeout(negotiationTimerRef.current)
      negotiationTimerRef.current = null
    }
  }

  function teardown() {
    clearNegotiationTimer()
    stopLatencyRef.current()
    const pc = pcRef.current
    if (pc) {
      pc.onicecandidate = null
      pc.ontrack = null
      try {
        pc.close()
      } catch {
        /* already closed */
      }
      pcRef.current = null
    }
    const client = clientRef.current
    if (client) {
      clientRef.current = null
      client.close()
    }
    pendingCandidatesRef.current = []
    const audio = audioRef.current
    if (audio) {
      audio.srcObject = null
      audio.pause()
    }
  }

  function stopReconnect() {
    reconnectActiveRef.current = false
    if (reconnectTimerRef.current != null) {
      window.clearTimeout(reconnectTimerRef.current)
      reconnectTimerRef.current = null
    }
  }

  /** Opens a fresh WS + WebRTC session with the same token. */
  function startSession() {
    teardown()

    const audio = audioRef.current ?? new Audio()
    audioRef.current = audio
    audio.autoplay = true
    audio.volume = volumeRef.current

    const client = new SignalingClient(SignalingClient.urlFor(token), {
      onOpen: () => {
        const pc = createReceiverPeer(client, {
          ptime: ptimeRef.current,
          onTrack: (stream) => {
            clearNegotiationTimer()
            audio.srcObject = stream
            audio.volume = volumeRef.current
            void audio.play().catch(() => undefined)
            // Back on the air — reset the backoff for next time.
            reconnectAttemptsRef.current = 0
            reconnectActiveRef.current = false
            wasConnectedRef.current = true
            setReconnectReason('lost')
            setPhase('connected')
            client.send({ type: 'identify', device: deviceName })
            stopLatencyRef.current = startLatencyReport(
              pc,
              ptimeRef.current,
              (ms) => {
                setLatency(ms)
                client.send({ type: 'latency', ms })
              },
              (sample) => {
                client.send({
                  type: 'latency_report',
                  network_ms: sample.rtt != null ? sample.rtt / 2 : null,
                  jitter_buffer_ms: sample.jitter,
                  packet_loss_percent: sample.packetLossPercent,
                })
              },
            )
          },
          onError: () => {
            stopReconnect()
            teardown()
            setPhase('error')
            setError({ title: "Can't connect", detail: 'Could not start the audio stream.' })
          },
        })
        pcRef.current = pc
      },
      onMessage: (msg) => handleMessage(msg),
      onClose: (info) => handleClose(info),
    })
    clientRef.current = client

    // If negotiation never completes, don't hang in Reconnecting forever.
    negotiationTimerRef.current = window.setTimeout(() => {
      negotiationTimerRef.current = null
      const p = phaseRef.current
      if (p === 'connecting' || p === 'reconnecting') {
        stopReconnect()
        teardown()
        setPhase('error')
        setError({ title: "Can't connect", detail: 'Could not establish the audio stream.' })
      }
    }, NEGOTIATION_TIMEOUT_MS)
  }

  /** Exponential backoff: 1s, 2s, 4s, 8s, capped at 15s, retry forever. */
  function scheduleReconnect(reason: ReconnectReason) {
    const delay = Math.min(BACKOFF_MAX_MS, BACKOFF_BASE_MS * 2 ** reconnectAttemptsRef.current)
    reconnectAttemptsRef.current += 1
    reconnectActiveRef.current = true
    setReconnectReason(reason)
    setLatency(null)
    setPhase('reconnecting')
    if (reconnectTimerRef.current != null) window.clearTimeout(reconnectTimerRef.current)
    reconnectTimerRef.current = window.setTimeout(() => {
      reconnectTimerRef.current = null
      if (reconnectActiveRef.current) startSession()
    }, delay)
  }

  function handleClose(info: SignalingCloseInfo) {
    const { code } = info
    if (code === CLOSE_CODES.MISSING_TOKEN || code === CLOSE_CODES.WRONG_TOKEN) {
      const reason =
        code === CLOSE_CODES.MISSING_TOKEN
          ? 'missing token'
          : wasConnectedRef.current
            ? 'The server restarted. Scan the QR code again to reconnect.'
            : 'wrong token'
      stopReconnect()
      teardown()
      setPhase('error')
      setError({ title: 'Pairing failed', detail: reason })
      return
    }
    const p = phaseRef.current
    if (p === 'connecting' || p === 'connected' || p === 'reconnecting') {
      teardown()
      scheduleReconnect('lost')
    }
  }

  function handleMessage(msg: ServerMessage) {
    const audio = audioRef.current
    switch (msg.type) {
      case 'hello':
        ptimeRef.current = msg.ptime
        break
      case 'answer': {
        const pc = pcRef.current
        if (!pc) return
        void pc
          .setRemoteDescription({ type: 'answer', sdp: msg.sdp })
          .then(() => {
            const pending = pendingCandidatesRef.current
            pendingCandidatesRef.current = []
            for (const c of pending) void pc.addIceCandidate(c).catch(() => undefined)
          })
          .catch(() => undefined)
        break
      }
      case 'ice': {
        if (!msg.candidate) break
        const pc = pcRef.current
        if (!pc) break
        if (!pc.remoteDescription) {
          pendingCandidatesRef.current.push(msg.candidate)
        } else {
          void pc.addIceCandidate(msg.candidate).catch(() => undefined)
        }
        break
      }
      case 'state':
        break
      case 'volume':
        volumeRef.current = msg.value
        if (audio) audio.volume = msg.value
        if (!draggingRef.current) setVolume(msg.value)
        break
      case 'disconnect':
        stopReconnect()
        teardown()
        setPhase('idle')
        setLatency(null)
        break
      case 'error':
        stopReconnect()
        teardown()
        setPhase('error')
        setError({ title: "Can't connect", detail: msg.message })
        break
      case 'device_changed':
        // Capture device switched on the computer — re-run the flow now.
        stopReconnect()
        teardown()
        reconnectAttemptsRef.current = 0
        setReconnectReason('device-changed')
        setLatency(null)
        setPhase('reconnecting')
        startSession()
        break
      case 'stats':
        break
    }
  }

  function connect() {
    if (phaseRef.current === 'connecting' || phaseRef.current === 'connected' || phaseRef.current === 'reconnecting')
      return

    // iOS autoplay unlock: must happen inside the user gesture.
    const unlock = new Audio()
    void unlock.play().catch(() => undefined)
    unlock.remove()

    stopReconnect()
    reconnectAttemptsRef.current = 0
    setError(null)
    setLatency(null)
    setPhase('connecting')
    startSession()
  }

  function disconnect() {
    stopReconnect()
    teardown()
    setPhase('idle')
    setLatency(null)
  }

  // Clean up timers and the session on unmount.
  useEffect(() => {
    return () => {
      stopReconnect()
      teardown()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // Coming back from background: if the connection is dead or reconnecting,
  // skip the backoff wait and try immediately.
  useEffect(() => {
    const onVisibility = () => {
      if (document.visibilityState !== 'visible') return
      const p = phaseRef.current
      if (p === 'reconnecting') {
        if (reconnectTimerRef.current != null) {
          window.clearTimeout(reconnectTimerRef.current)
          reconnectTimerRef.current = null
        }
        startSession()
      } else if (p === 'connecting' && clientRef.current?.readyState !== WebSocket.OPEN) {
        // WS stuck while opening — start a fresh attempt.
        startSession()
      }
    }
    document.addEventListener('visibilitychange', onVisibility)
    return () => document.removeEventListener('visibilitychange', onVisibility)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // While connecting, surface a server that isn't running.
  useEffect(() => {
    if (phaseRef.current !== 'connecting') return
    if (serverState && !serverState.running) {
      stopReconnect()
      teardown()
      setPhase('error')
      setError({ title: "Can't connect", detail: "The server isn't running. Start AudioBridge on your computer." })
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [serverState])

  return (
    <main
      className="flex min-h-dvh flex-col bg-canvas px-6"
      style={{
        paddingTop: 'max(env(safe-area-inset-top), 20px)',
        paddingBottom: 'max(env(safe-area-inset-bottom), 20px)',
      }}
    >
      <header className="flex items-center justify-between">
        <span className="text-[15px] font-bold tracking-tight">AudioBridge</span>
        {phase === 'connected' ? <span className="text-[13px] text-sub">{deviceName}</span> : null}
      </header>

      <div className="flex flex-1 flex-col justify-center py-10">
        {phase === 'idle' ? (
          <div className="anim-rise">
            <h1 className="text-[26px] font-bold tracking-tight">Ready to connect.</h1>
            <p className="mt-2 max-w-xs text-[15px] leading-relaxed text-sub">
              Your phone will play audio from the computer running AudioBridge.
            </p>
            <Button size="lg" variant="primary" className="mt-8 w-full max-w-[280px]" onClick={connect}>
              Connect
            </Button>
          </div>
        ) : null}

        {phase === 'connecting' ? (
          <div className="anim-rise">
            <h1 className="text-[26px] font-bold tracking-tight">
              Connecting
              <span className="dot-pulse" aria-hidden="true">
                …
              </span>
            </h1>
            <p className="mt-2 max-w-xs text-[15px] leading-relaxed text-sub">
              Opening an audio stream from the server.
            </p>
          </div>
        ) : null}

        {phase === 'reconnecting' ? (
          <div className="anim-rise">
            {reconnectReason === 'device-changed' ? (
              <>
                <div className="flex items-center gap-2.5">
                  <span className="h-2 w-2 rounded-full bg-accent" aria-hidden="true" />
                  <h1 className="text-[22px] font-bold tracking-tight">Audio device changed on the computer</h1>
                </div>
                <p className="mt-2 max-w-xs text-[15px] leading-relaxed text-sub">Reconnecting…</p>
              </>
            ) : (
              <>
                <div className="flex items-center gap-2.5">
                  <span className="h-2 w-2 rounded-full bg-sub dot-pulse-slow" aria-hidden="true" />
                  <h1 className="text-[26px] font-bold tracking-tight">Reconnecting…</h1>
                </div>
                <p className="mt-2 max-w-xs text-[15px] leading-relaxed text-sub">
                  Waiting for the server to come back.
                </p>
              </>
            )}
          </div>
        ) : null}

        {phase === 'connected' ? (
          <div className="anim-rise flex flex-col items-center text-center">
            <h1 className="text-[26px] font-bold tracking-tight">Connected · Streaming</h1>
            <p className="mt-1 text-[13px] text-sub">Streaming to {deviceName}</p>
            <LatencyDisplay ms={latency} className="mt-8" />
            <VolumeControl
              volume={volume}
              onVolume={(v) => {
                volumeRef.current = v
                if (audioRef.current) audioRef.current.volume = v
                setVolume(v)
              }}
              onDragStart={() => {
                draggingRef.current = true
              }}
              onDragEnd={() => {
                draggingRef.current = false
              }}
              className="mt-8 w-full max-w-[320px]"
            />
            <Button variant="secondary" size="lg" className="mt-10 w-full max-w-[280px]" onClick={disconnect}>
              <Unplug size={16} strokeWidth={1.5} />
              Disconnect
            </Button>
          </div>
        ) : null}

        {phase === 'error' ? (
          <div className="anim-rise">
            <h1 className="text-[22px] font-bold tracking-tight">{error?.title ?? "Can't connect"}</h1>
            <p className="mt-2 max-w-xs text-[15px] leading-relaxed text-sub">
              {error?.detail ?? 'Something went wrong.'}
            </p>
            <Button size="lg" variant="primary" className="mt-8 w-full max-w-[280px]" onClick={connect}>
              Try again
            </Button>
          </div>
        ) : null}
      </div>

      <footer className="text-center text-[12px] text-dim">
        {serverError
          ? 'Server offline'
          : serverState
            ? serverState.running
              ? 'Server online'
              : 'Server offline'
            : 'Checking server…'}
      </footer>
    </main>
  )
}