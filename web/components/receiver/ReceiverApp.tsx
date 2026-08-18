'use client'

import { useEffect, useRef, useState } from 'react'
import { Unplug } from 'lucide-react'
import { Button } from '@/components/ui/Button'
import { LatencyDisplay } from './LatencyDisplay'
import { VolumeControl } from './VolumeControl'
import { CLOSE_CODES, SignalingClient, type ServerMessage } from '@/lib/ws'
import { createReceiverPeer, startLatencyReport } from '@/lib/webrtc'
import { getState } from '@/lib/api'
import { usePolling } from '@/lib/usePolling'

type Phase = 'idle' | 'connecting' | 'connected' | 'error'

interface ReceiverError {
  title: string
  detail: string
}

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

  const { data: serverState } = usePolling(getState, 1000)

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

  const teardown = () => {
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

  useEffect(() => {
    return () => teardown()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const handleMessage = (msg: ServerMessage) => {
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
        teardown()
        setPhase('idle')
        setLatency(null)
        break
      case 'error':
        teardown()
        setPhase('error')
        setError({ title: "Can't connect", detail: msg.message })
        break
      case 'stats':
        break
    }
  }

  const connect = () => {
    if (phaseRef.current === 'connecting' || phaseRef.current === 'connected') return

    // iOS autoplay unlock: must happen inside the user gesture.
    const unlock = new Audio()
    void unlock.play().catch(() => undefined)
    unlock.remove()

    setPhase('connecting')
    setError(null)
    setLatency(null)

    const audio = audioRef.current ?? new Audio()
    audioRef.current = audio
    audio.autoplay = true
    audio.volume = volumeRef.current

    const client = new SignalingClient(SignalingClient.urlFor(token), {
      onMessage: handleMessage,
      onClose: ({ code }) => {
        if (code === CLOSE_CODES.MISSING_TOKEN || code === CLOSE_CODES.WRONG_TOKEN) {
          const reason = code === CLOSE_CODES.MISSING_TOKEN ? 'missing token' : 'wrong token'
          teardown()
          setPhase('error')
          setError({ title: 'Pairing failed', detail: reason })
          return
        }
        const wasConnected = phaseRef.current === 'connected'
        teardown()
        if (wasConnected) {
          setPhase('idle')
          setLatency(null)
        } else {
          setPhase('error')
          setError({ title: "Can't connect", detail: 'Connection closed before pairing completed.' })
        }
      },
    })
    clientRef.current = client

    const pc = createReceiverPeer(client, {
      ptime: ptimeRef.current,
      onTrack: (stream) => {
        audio.srcObject = stream
        audio.volume = volumeRef.current
        void audio.play().catch(() => undefined)
        setPhase('connected')
        client.send({ type: 'identify', device: deviceName })
        stopLatencyRef.current = startLatencyReport(
          pc,
          ptimeRef.current,
          (ms) => {
            setLatency(ms)
            client.send({ type: 'latency', ms })
          },
        )
      },
      onError: () => {
        teardown()
        setPhase('error')
        setError({ title: "Can't connect", detail: 'Could not start the audio stream.' })
      },
    })
    pcRef.current = pc
  }

  const disconnect = () => {
    teardown()
    setPhase('idle')
    setLatency(null)
  }

  // While connecting, surface a server that isn't running.
  useEffect(() => {
    if (phaseRef.current !== 'connecting') return
    if (serverState && !serverState.running) {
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
        {serverState ? (serverState.running ? 'Server online' : 'Server offline') : 'Checking server…'}
      </footer>
    </main>
  )
}