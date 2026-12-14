import { useEffect, useRef, useState } from 'react';
import {
  Button,
  Card,
  CardBody,
  Chip,
  Input,
  Radio,
  RadioGroup,
  Slider,
  Switch,
} from '@heroui/react';

type Mode = 'Low' | 'Balanced' | 'Music';
type Phase = 'boot' | 'pairing' | 'active' | 'connecting' | 'connected' | 'reconnecting' | 'background' | 'off';

interface BridgeStatus {
  running: boolean;
  clients: number;
  capture: boolean;
  auth_required?: boolean;
  volume: number;
  mode: Mode;
  format: { sample_rate: number; channels: number; frame_ms: number };
  pipeline?: { dropped_frames?: number };
  capture_stats?: { dropped_frames?: number; peak?: number } | null;
  devices?: { id: number; name: string }[];
}

interface SignalMessage {
  type?: string;
  mode?: Mode;
  sdp?: string;
  candidate?: RTCIceCandidateInit;
}

type ReceiverExt = RTCRtpReceiver & { jitterBufferTarget?: number; playoutDelayHint?: number };

const MODES: Mode[] = ['Low', 'Balanced', 'Music'];
const MODE_SUB: Record<Mode, string> = { Low: '10 ms', Balanced: '20 ms', Music: '256 kbps' };
const JITTER_TARGETS: Record<Mode, number> = { Low: 20, Balanced: 40, Music: 60 };
const BAR_HEIGHTS = ['24%', '42%', '64%', '34%', '82%', '50%', '94%', '58%', '74%', '38%', '66%', '46%', '26%'];

const isMode = (value: unknown): value is Mode =>
  value === 'Low' || value === 'Balanced' || value === 'Music';

// TS lib has playsInline only on HTMLVideoElement; iOS Safari honors it on audio too.
const setPlaysInline = (el: HTMLAudioElement) => {
  el.setAttribute('playsinline', 'true');
  (el as unknown as { playsInline: boolean }).playsInline = true;
};

// Consume ?token= once at import, mirroring the previous app.js boot.
const urlToken = ((): string | null => {
  const token = new URLSearchParams(location.search).get('token');
  if (token) {
    localStorage.setItem('audiobridge-token', token);
    history.replaceState({}, '', location.pathname + location.hash);
  }
  return token;
})();

export default function App() {
  const [needsToken, setNeedsToken] = useState(false);
  const [statusText, setStatusText] = useState('Searching');
  const [live, setLive] = useState(false);
  const [hint, setHint] = useState('Run audiobridge pair on the bridge, then open the link it prints.');
  const [connected, setConnected] = useState(false);
  const [bgActive, setBgActive] = useState(false);
  const [bgBusy, setBgBusy] = useState(false);
  const [mode, setMode] = useState<Mode>('Balanced');
  const [volumePct, setVolumePct] = useState(100);
  const [tokenInput, setTokenInput] = useState('');
  const [statusData, setStatusData] = useState<BridgeStatus | null>(null);
  const [bgToggle, setBgToggle] = useState(() => localStorage.getItem('audiobridge-background') === '1');

  // Engine state lives in refs, mirroring the module-scope variables in app.js.
  // Event handlers are assigned once per connection and must not read React state.
  const tokenRef = useRef<string | null>(urlToken || localStorage.getItem('audiobridge-token'));
  const needsTokenRef = useRef(false);
  const authorizedRef = useRef(false);
  const phaseRef = useRef<Phase>('boot');
  const modeRef = useRef<Mode>('Balanced');
  const pendingModeRef = useRef<Mode | null>(null);
  const volumeRef = useRef(1);
  const volumeInitRef = useRef(false);
  const bgToggleRef = useRef(bgToggle);
  const bgActiveRef = useRef(false);
  const bgBusyRef = useRef(false);
  const socketRef = useRef<WebSocket | null>(null);
  const peerRef = useRef<RTCPeerConnection | null>(null);
  const receiverRef = useRef<RTCRtpReceiver | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const ctxRef = useRef<AudioContext | null>(null);
  const gainRef = useRef<GainNode | null>(null);
  const limiterRef = useRef<DynamicsCompressorNode | null>(null);
  const mediaSourceRef = useRef<MediaStreamAudioSourceNode | null>(null);
  const playbackStreamRef = useRef<MediaStream | null>(null);
  const elementOnlyRef = useRef(false);
  const attemptsRef = useRef(0);
  const reconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const disconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const volumeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const bgAbortRef = useRef<AbortController | null>(null);
  const bgWatchdogRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const authHeaders = (): Record<string, string> =>
    tokenRef.current ? { authorization: `Bearer ${tokenRef.current}` } : {};

  const wsUrl = (): string => {
    const base = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`;
    return tokenRef.current ? `${base}?token=${encodeURIComponent(tokenRef.current)}` : base;
  };
  const streamUrl = (): string =>
    tokenRef.current ? `/stream.wav?token=${encodeURIComponent(tokenRef.current)}` : '/stream.wav';

  const send = (message: unknown) => {
    if (socketRef.current?.readyState === WebSocket.OPEN) {
      socketRef.current.send(JSON.stringify(message));
    }
  };

  const setStatus = (text: string, isLive = false) => {
    setStatusText(text);
    setLive(isLive);
  };

  const applyJitterTarget = (targetMode: Mode): number => {
    const targetMs = JITTER_TARGETS[targetMode] ?? JITTER_TARGETS.Balanced;
    const receiver = receiverRef.current;
    if (!receiver) return targetMs;
    if ('jitterBufferTarget' in receiver) (receiver as ReceiverExt).jitterBufferTarget = targetMs;
    if ('playoutDelayHint' in receiver) (receiver as ReceiverExt).playoutDelayHint = targetMs / 1000;
    return targetMs;
  };

  const ensureContext = (): AudioContext => {
    if (!ctxRef.current) {
      const Ctor =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
      ctxRef.current = new Ctor();
    }
    return ctxRef.current;
  };

  const applyVolumeLocal = (level: number) => {
    volumeRef.current = level;
    const el = audioRef.current;
    if ((elementOnlyRef.current || bgActiveRef.current) && el) el.volume = level;
    const ctx = ctxRef.current;
    if (gainRef.current && ctx) gainRef.current.gain.setTargetAtTime(level, ctx.currentTime, 0.025);
  };

  const ensureAudioElement = (): HTMLAudioElement => {
    if (!audioRef.current) {
      const el = new Audio();
      el.autoplay = true;
      setPlaysInline(el);
      audioRef.current = el;
    }
    // iOS needs the media-session sink in the DOM to keep loading.
    if (!audioRef.current.parentNode) document.body.appendChild(audioRef.current);
    return audioRef.current;
  };

  function cleanup() {
    if (reconnectTimerRef.current) { clearTimeout(reconnectTimerRef.current); reconnectTimerRef.current = null; }
    if (disconnectTimerRef.current) { clearTimeout(disconnectTimerRef.current); disconnectTimerRef.current = null; }
    const peer = peerRef.current;
    if (peer) {
      peer.ontrack = null;
      peer.onicecandidate = null;
      peer.onconnectionstatechange = null;
      peer.close();
      peerRef.current = null;
    }
    const socket = socketRef.current;
    if (socket) {
      // Null handlers first: manual teardown must not trigger reconnect or auth checks.
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      socket.close();
      socketRef.current = null;
    }
    try { mediaSourceRef.current?.disconnect(); } catch { /* already disconnected */ }
    mediaSourceRef.current = null;
    try { gainRef.current?.disconnect(); } catch { /* already disconnected */ }
    gainRef.current = null;
    try { limiterRef.current?.disconnect(); } catch { /* already disconnected */ }
    limiterRef.current = null;
    receiverRef.current = null;
    if (bgAbortRef.current) { bgAbortRef.current.abort(); bgAbortRef.current = null; }
    if (bgWatchdogRef.current) { clearTimeout(bgWatchdogRef.current); bgWatchdogRef.current = null; }
    bgActiveRef.current = false;
    setBgActive(false);
    const el = audioRef.current;
    if (el) {
      try { el.pause(); el.srcObject = null; el.removeAttribute('src'); el.load(); } catch { /* element gone */ }
      el.remove();
      audioRef.current = null;
    }
    elementOnlyRef.current = false;
    playbackStreamRef.current = null;
    setConnected(false);
  }

  const onUnauthorized = () => {
    tokenRef.current = null;
    needsTokenRef.current = true;
    authorizedRef.current = false;
    localStorage.removeItem('audiobridge-token');
    setNeedsToken(true);
    phaseRef.current = 'pairing';
    cleanup();
    setStatusText('Pairing needed');
    setLive(false);
    setHint('This device is not paired. Paste the token from the bridge log.');
  };

  const scheduleReconnect = () => {
    if (bgActiveRef.current || reconnectTimerRef.current || needsTokenRef.current) return;
    const delay = Math.min(15000, 1000 * 2 ** attemptsRef.current++);
    phaseRef.current = 'reconnecting';
    setStatus(`Reconnecting in ${Math.ceil(delay / 1000)}s…`);
    reconnectTimerRef.current = setTimeout(() => {
      reconnectTimerRef.current = null;
      cleanup();
      if (!bgActiveRef.current) openSocket();
    }, delay);
  };

  const checkDisconnected = () => {
    if (disconnectTimerRef.current) return;
    disconnectTimerRef.current = setTimeout(() => {
      disconnectTimerRef.current = null;
      if (peerRef.current?.connectionState === 'disconnected') scheduleReconnect();
    }, 2000);
  };

  const onPeerState = () => {
    const connectionState = peerRef.current?.connectionState;
    if (connectionState === 'failed' || connectionState === 'closed') {
      if (disconnectTimerRef.current) { clearTimeout(disconnectTimerRef.current); disconnectTimerRef.current = null; }
      scheduleReconnect();
    } else if (connectionState === 'disconnected') {
      checkDisconnected();
    }
  };

  // Returns 'ok' when the bridge accepted the request (with or without a token),
  // 'unauthorized' on 401 (token prompt shown), 'error' on network/other failures.
  const fetchStatus = async (): Promise<'ok' | 'unauthorized' | 'error'> => {
    try {
      const response = await fetch('/api/status', { cache: 'no-store', headers: authHeaders() });
      if (response.status === 401) { onUnauthorized(); return 'unauthorized'; }
      if (!response.ok) return 'error';
      const data = (await response.json()) as BridgeStatus;
      authorizedRef.current = true;
      needsTokenRef.current = false;
      setNeedsToken(false);
      setStatusData(data);
      if (isMode(data.mode)) {
        if (pendingModeRef.current === null) {
          modeRef.current = data.mode;
          setMode(data.mode);
        }
        if (receiverRef.current) applyJitterTarget(data.mode);
      }
      if (!volumeInitRef.current && typeof data.volume === 'number' && Number.isFinite(data.volume)) {
        volumeInitRef.current = true;
        const level = Math.min(1, Math.max(0, data.volume));
        setVolumePct(Math.round(level * 100));
        applyVolumeLocal(level);
      }
      const phase = phaseRef.current;
      if (phase === 'boot' || phase === 'pairing' || phase === 'active') {
        phaseRef.current = 'active';
        setStatus(data.capture ? 'Ready' : 'Bridge online · capture unavailable');
        if (phase === 'boot') setHint('This device is paired locally.');
      }
      return 'ok';
    } catch {
      return 'error';
    }
  };

  const updateMediaSession = () => {
    if (!('mediaSession' in navigator)) return;
    navigator.mediaSession.metadata = new MediaMetadata({
      title: 'AudioBridge',
      artist: 'Local audio receiver',
      album: 'AudioBridge',
    });
    const play = () => {
      ctxRef.current?.resume().catch(() => {});
      audioRef.current?.play().catch(() => {});
    };
    const pause = () => {
      audioRef.current?.pause();
      ctxRef.current?.suspend().catch(() => {});
    };
    for (const [action, handler] of [['play', play], ['pause', pause]] as const) {
      try { navigator.mediaSession.setActionHandler(action, handler); } catch { /* optional action */ }
    }
  };

  const prepareAudio = async (stream: MediaStream) => {
    playbackStreamRef.current = stream;
    const ctx = ensureContext();
    if (ctx.state === 'suspended') await ctx.resume().catch(() => {});
    const audio = ensureAudioElement();
    // The element is only a media-session sink on iOS; it never reaches the graph.
    audio.muted = true;
    audio.volume = 1;
    audio.srcObject = stream;
    if (!elementOnlyRef.current && !mediaSourceRef.current) {
      try {
        mediaSourceRef.current = ctx.createMediaStreamSource(stream);
      } catch (error) {
        console.warn('AudioBridge: Web Audio source unavailable, using element playback.', error);
        elementOnlyRef.current = true;
        mediaSourceRef.current = null;
        audio.muted = false;
        audio.volume = volumeRef.current;
      }
      if (mediaSourceRef.current) {
        const limiter = ctx.createDynamicsCompressor();
        limiter.threshold.value = -3;
        limiter.knee.value = 6;
        limiter.ratio.value = 4;
        limiter.attack.value = 0.003;
        limiter.release.value = 0.12;
        limiterRef.current = limiter;
        if (!gainRef.current) gainRef.current = ctx.createGain();
        mediaSourceRef.current.connect(limiter).connect(gainRef.current).connect(ctx.destination);
      }
    }
    applyVolumeLocal(volumeRef.current);
    await audio.play().catch(() => {
      setHint('Tap Connect again to allow audio playback.');
    });
    updateMediaSession();
  };

  const primePlayback = async () => {
    const ctx = ensureContext();
    if (ctx.state === 'suspended') await ctx.resume().catch(() => {});
    const audio = ensureAudioElement();
    audio.muted = true;
    audio.volume = 1;
    if (!gainRef.current) {
      gainRef.current = ctx.createGain();
      gainRef.current.gain.value = volumeRef.current;
      gainRef.current.connect(ctx.destination);
    }
  };

  const negotiate = async (message: SignalMessage) => {
    if (message.type === 'hello') {
      const helloMode: Mode = isMode(message.mode) ? message.mode : 'Balanced';
      modeRef.current = helloMode;
      setMode(helloMode);
      await primePlayback();
      const peer = new RTCPeerConnection({ iceServers: [] });
      peerRef.current = peer;
      const transceiver = peer.addTransceiver('audio', { direction: 'recvonly' });
      receiverRef.current = transceiver.receiver;
      applyJitterTarget(helloMode);
      send({
        type: 'device',
        name: localStorage.getItem('audiobridge-device-name') || `${navigator.platform || 'Browser'} receiver`,
      });
      peer.onicecandidate = (event) => {
        if (event.candidate) send({ type: 'ice', candidate: event.candidate.toJSON() });
      };
      peer.ontrack = (event) => {
        void prepareAudio(event.streams[0]);
        attemptsRef.current = 0;
        phaseRef.current = 'connected';
        setStatus('Connected', true);
        setConnected(true);
      };
      peer.onconnectionstatechange = onPeerState;
      const offer = await peer.createOffer();
      await peer.setLocalDescription(offer);
      send({ type: 'offer', sdp: offer.sdp || '' });
    } else if (message.type === 'answer' && peerRef.current) {
      await peerRef.current.setRemoteDescription({ type: 'answer', sdp: message.sdp });
    } else if (message.type === 'ice' && peerRef.current && message.candidate) {
      await peerRef.current.addIceCandidate(message.candidate).catch(() => {});
    }
  };

  function openSocket() {
    if (bgActiveRef.current) return;
    if (needsTokenRef.current) {
      setStatusText('Pairing needed');
      setHint('Open the pairing link from the bridge log, including its token.');
      return;
    }
    phaseRef.current = 'connecting';
    setStatus('Connecting…');
    const socket = new WebSocket(wsUrl());
    socketRef.current = socket;
    socket.onopen = () => {
      setHint('Audio is streamed directly over your local network.');
    };
    socket.onmessage = (event) => {
      try {
        void negotiate(JSON.parse(event.data) as SignalMessage);
      } catch {
        setStatus('Invalid bridge response');
      }
    };
    socket.onerror = () => setStatus('Connection error');
    socket.onclose = async () => {
      socketRef.current = null;
      setConnected(false);
      // A 401 here means the token was rejected: surface the token prompt.
      const result = await fetchStatus();
      if (result === 'unauthorized') return;
      if (phaseRef.current === 'off') return;
      scheduleReconnect();
    };
  }

  // Ported from app.js enableBackgroundAudio: listeners before src, canplay
  // retry, 10s stall watchdog, iOS-safe error handling.
  const enableBackgroundAudio = async () => {
    if (bgActiveRef.current || bgBusyRef.current) return;
    if (needsTokenRef.current) {
      setHint('Pair the bridge before enabling background audio.');
      bgToggleRef.current = false;
      setBgToggle(false);
      localStorage.setItem('audiobridge-background', '0');
      return;
    }
    bgBusyRef.current = true;
    setBgBusy(true);
    try {
      cleanup();
      bgActiveRef.current = true;
      setBgActive(true);
      phaseRef.current = 'background';
      localStorage.setItem('audiobridge-background', '1');

      const el = new Audio();
      audioRef.current = el;
      const abort = new AbortController();
      bgAbortRef.current = abort;
      setPlaysInline(el);
      el.preload = 'auto';
      el.autoplay = false;
      el.muted = false;
      el.volume = volumeRef.current;
      // Append to the DOM before setting src: iOS will not start loading a
      // detached media element, and setting src starts the load immediately.
      document.body.appendChild(el);

      let playing = false;
      const describe = () =>
        `code=${el.error?.code ?? 'none'}${el.error?.message ? ` (${el.error.message})` : ''} ready=${el.readyState} net=${el.networkState} paused=${el.paused}`;
      const fail = (message: string) => {
        abort.abort();
        if (bgWatchdogRef.current) { clearTimeout(bgWatchdogRef.current); bgWatchdogRef.current = null; }
        console.error('AudioBridge background audio failed:', describe());
        setHint(message);
        setStatus('Connection error');
        try { el.pause(); el.removeAttribute('src'); el.load(); } catch { /* element gone */ }
        el.remove();
        if (audioRef.current === el) audioRef.current = null;
        bgActiveRef.current = false;
        setBgActive(false);
        phaseRef.current = 'active';
        localStorage.setItem('audiobridge-background', '0');
        bgToggleRef.current = false;
        setBgToggle(false);
      };

      el.addEventListener('playing', () => {
        playing = true;
        if (bgWatchdogRef.current) { clearTimeout(bgWatchdogRef.current); bgWatchdogRef.current = null; }
      }, { signal: abort.signal });
      // iOS sometimes leaves the element paused at canplay despite play().
      el.addEventListener('canplay', () => {
        if (audioRef.current === el && el.paused) {
          el.play().catch((error) => console.warn('AudioBridge background audio canplay play() retry failed:', error));
        }
      }, { signal: abort.signal });
      el.addEventListener('error', () => {
        if (audioRef.current !== el || !bgActiveRef.current) return;
        console.error('AudioBridge background audio error event:', describe());
        // A stream that is actually playing survives a transient error event
        // on iOS (e.g. a range retry); only tear down when playback is down.
        if (playing && !el.paused && el.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA) {
          setHint(`Background audio error (${describe()}); still playing.`);
          return;
        }
        fail(`Background audio stream failed (${describe()}). Tap to retry.`);
      }, { signal: abort.signal });

      el.src = streamUrl();

      // No playing/error within 10s means the stream stalled silently; fail
      // with diagnostics instead of leaving play() pending forever.
      bgWatchdogRef.current = setTimeout(() => {
        bgWatchdogRef.current = null;
        if (audioRef.current !== el || !bgActiveRef.current || playing) return;
        fail(`Background audio stalled (${describe()}). Tap to retry.`);
      }, 10000);

      try {
        await el.play();
      } catch (error) {
        console.error('AudioBridge background audio play() failed:', error, describe());
        if (audioRef.current !== el || !bgActiveRef.current) return;
        if (!(!el.paused && el.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA)) {
          const name = error instanceof Error ? error.name : 'Error';
          const text = error instanceof Error ? error.message : String(error);
          fail(`Could not start background audio (${name}: ${text}; ${describe()}). Tap to retry.`);
          return;
        }
        // play() rejected (interrupted) but the element is playing; keep it.
      }
      if (audioRef.current !== el || !bgActiveRef.current) return;

      setStatus('Background audio', true);
      setHint('Background audio keeps playing when this tab is backgrounded.');
      updateMediaSession();
    } finally {
      bgBusyRef.current = false;
      setBgBusy(false);
    }
  };

  const disableBackgroundAudio = async () => {
    if (bgBusyRef.current) return;
    if (!bgActiveRef.current) {
      localStorage.setItem('audiobridge-background', '0');
      bgToggleRef.current = false;
      setBgToggle(false);
      return;
    }
    bgBusyRef.current = true;
    setBgBusy(true);
    try {
      if (bgAbortRef.current) { bgAbortRef.current.abort(); bgAbortRef.current = null; }
      if (bgWatchdogRef.current) { clearTimeout(bgWatchdogRef.current); bgWatchdogRef.current = null; }
      const el = audioRef.current;
      if (el) {
        audioRef.current = null;
        try { el.pause(); el.removeAttribute('src'); el.load(); } catch { /* element gone */ }
        el.remove();
      }
      bgActiveRef.current = false;
      setBgActive(false);
      localStorage.setItem('audiobridge-background', '0');
      bgToggleRef.current = false;
      setBgToggle(false);

      // Restore the muted media-session sink and re-establish WebRTC.
      await primePlayback();
      if (authorizedRef.current) openSocket();
    } finally {
      bgBusyRef.current = false;
      setBgBusy(false);
    }
  };

  const postJson = async (path: string, body: unknown): Promise<Response> =>
    fetch(path, {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...authHeaders() },
      body: JSON.stringify(body),
    });

  const onConnectPress = async () => {
    // Persisted background mode shows the switch on but must not autoplay on
    // load; the first tap starts the stream inside this user gesture.
    if (bgToggleRef.current && !bgActiveRef.current) {
      await enableBackgroundAudio();
      return;
    }
    if (bgActiveRef.current) return;
    if (socketRef.current?.readyState === WebSocket.OPEN || peerRef.current) {
      phaseRef.current = 'off';
      cleanup();
      setStatus('Disconnected');
      return;
    }
    cleanup();
    await primePlayback();
    openSocket();
  };

  const onModeChange = async (next: string) => {
    if (!isMode(next)) return;
    if (needsTokenRef.current) {
      setHint('Pair the bridge before changing modes.');
      return;
    }
    pendingModeRef.current = next;
    try {
      const response = await postJson('/api/settings', { mode: next });
      if (response.status === 401) { onUnauthorized(); return; }
      if (!response.ok) throw new Error('settings rejected');
      modeRef.current = next;
      setMode(next);
      applyJitterTarget(next);
      setHint(`Mode set to ${next}.`);
    } catch {
      setHint('Could not change mode. Check the bridge and retry.');
    } finally {
      pendingModeRef.current = null;
    }
  };

  const onVolumeChange = (value: number | number[]) => {
    const pct = Array.isArray(value) ? value[0] : value;
    setVolumePct(Math.round(pct));
    applyVolumeLocal(pct / 100);
    if (volumeTimerRef.current) clearTimeout(volumeTimerRef.current);
    volumeTimerRef.current = setTimeout(async () => {
      volumeTimerRef.current = null;
      if (needsTokenRef.current) return;
      try {
        const response = await postJson('/api/volume', { volume: volumeRef.current });
        if (response.status === 401) onUnauthorized();
      } catch { /* local playback already applied; next poll resyncs status */ }
    }, 300);
  };

  const onBackgroundToggle = async (on: boolean) => {
    bgToggleRef.current = on;
    setBgToggle(on);
    localStorage.setItem('audiobridge-background', on ? '1' : '0');
    if (on) {
      await enableBackgroundAudio();
    } else {
      await disableBackgroundAudio();
    }
  };

  const onTokenSubmit = async () => {
    const token = tokenInput.trim();
    if (!token) return;
    tokenRef.current = token;
    localStorage.setItem('audiobridge-token', token);
    const result = await fetchStatus();
    if (result === 'ok') {
      setTokenInput('');
      setHint('This device is paired locally.');
    } else if (result === 'unauthorized') {
      setHint('That token was not accepted. Paste the token from the bridge log and try again.');
    } else {
      setHint('Make sure the AudioBridge daemon is running, then retry.');
    }
  };

  useEffect(() => {
    let cancelled = false;
    const poll = async () => {
      const result = await fetchStatus();
      if (cancelled) return;
      if (result === 'error' && (phaseRef.current === 'boot' || phaseRef.current === 'active')) {
        phaseRef.current = 'active';
        setStatus('Bridge unavailable');
        setHint('Make sure the AudioBridge daemon is running, then retry.');
      }
    };
    void poll();
    const id = setInterval(() => { void poll(); }, 2000);
    return () => {
      cancelled = true;
      clearInterval(id);
      if (volumeTimerRef.current) clearTimeout(volumeTimerRef.current);
      cleanup();
    };
    // Engine functions use refs only, so the first-render closures stay valid.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const resume = () => {
      const ctx = ctxRef.current;
      if (ctx?.state === 'suspended') void ctx.resume().catch(() => {});
      if (playbackStreamRef.current && audioRef.current?.paused && !bgActiveRef.current) {
        void audioRef.current.play().catch(() => {});
      }
    };
    const onVisibility = () => {
      if (document.visibilityState !== 'visible') return;
      resume();
      if (peerRef.current?.connectionState === 'failed') scheduleReconnect();
      else if (peerRef.current?.connectionState === 'disconnected') checkDisconnected();
    };
    document.addEventListener('visibilitychange', onVisibility);
    window.addEventListener('pageshow', resume);
    return () => {
      document.removeEventListener('visibilitychange', onVisibility);
      window.removeEventListener('pageshow', resume);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const dropped =
    statusData?.pipeline?.dropped_frames ?? statusData?.capture_stats?.dropped_frames ?? null;
  const formatText = statusData
    ? `${Math.round(statusData.format.sample_rate / 1000)} kHz · ${statusData.format.channels} ch · ${statusData.format.frame_ms} ms`
    : '—';
  const stageTitle = needsToken
    ? 'Pairing needed'
    : bgActive
      ? 'Background audio'
      : connected
        ? 'Connected'
        : 'Local audio.';

  return (
    <div className="min-h-dvh bg-background font-sans text-foreground">
      <div className="mx-auto flex min-h-dvh w-full max-w-md flex-col px-5 pb-10 pt-[max(1.25rem,env(safe-area-inset-top))]">
        <header className="flex items-center justify-between gap-3 py-2">
          <div className="flex items-center gap-2.5">
            <svg width="26" height="26" viewBox="0 0 26 26" aria-hidden="true" className="text-primary">
              <rect x="2" y="9" width="3.4" height="8" rx="1.7" fill="currentColor" />
              <rect x="8" y="4" width="3.4" height="18" rx="1.7" fill="currentColor" />
              <rect x="14" y="7" width="3.4" height="12" rx="1.7" fill="currentColor" opacity="0.75" />
              <rect x="20" y="10" width="3.4" height="6" rx="1.7" fill="currentColor" opacity="0.55" />
            </svg>
            <h1 className="text-lg font-semibold tracking-tight">AudioBridge</h1>
          </div>
          <Chip
            size="sm"
            variant="flat"
            color={live ? 'success' : 'default'}
            classNames={{
              base: 'border border-divider bg-content2/60',
              content: 'flex items-center gap-2 font-medium',
            }}
          >
            <span
              className={
                live
                  ? 'size-2 shrink-0 animate-pulse rounded-full bg-success'
                  : 'size-2 shrink-0 rounded-full bg-default-400'
              }
            />
            {statusText}
          </Chip>
        </header>

        <main className="mt-4 flex flex-col gap-4">
          {needsToken && (
            <Card className="border border-divider bg-content1/60 shadow-none">
              <CardBody className="flex flex-col gap-3 p-5">
                <div>
                  <p className="text-sm font-semibold">This device is not paired</p>
                  <p className="mt-1 text-sm text-default-400">
                    Open the pairing link from the bridge log, or paste its token below.
                  </p>
                </div>
                <Input
                  label="Token"
                  type="password"
                  variant="bordered"
                  placeholder="Paste pairing token"
                  autoComplete="off"
                  value={tokenInput}
                  onValueChange={setTokenInput}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter') void onTokenSubmit();
                  }}
                  classNames={{ input: 'text-base' }}
                />
                <Button
                  color="primary"
                  className="font-medium"
                  isDisabled={!tokenInput.trim()}
                  onPress={() => void onTokenSubmit()}
                >
                  Use token
                </Button>
              </CardBody>
            </Card>
          )}

          <Card className="border border-divider bg-content1/40 shadow-none">
            <CardBody className="flex flex-col gap-5 p-6">
              <div className="flex items-center gap-3">
                <span className="text-[11px] font-semibold uppercase tracking-[0.18em] text-default-400">
                  Receiver
                </span>
                <span className="h-px flex-1 bg-divider" aria-hidden="true" />
                <span className="font-mono text-[11px] text-default-400">
                  {statusData ? `${statusData.clients} connected` : '—'}
                </span>
              </div>

              <div className={`viz flex h-16 items-end gap-1.5 ${live ? 'viz-live' : ''}`} aria-hidden="true">
                {BAR_HEIGHTS.map((h, index) => (
                  <i
                    key={index}
                    style={{ '--h': h, animationDelay: `${index * 90}ms` } as React.CSSProperties}
                  />
                ))}
              </div>

              <div>
                <h2 className="text-3xl font-semibold leading-tight tracking-tight">{stageTitle}</h2>
                <p className="mt-2 min-h-10 text-sm leading-relaxed text-default-400" aria-live="polite">
                  {hint}
                </p>
              </div>

              <Button
                color={connected ? 'danger' : 'primary'}
                variant={connected ? 'flat' : 'solid'}
                size="lg"
                radius="lg"
                className="h-14 text-base font-semibold"
                isDisabled={needsToken || bgBusy || bgActive}
                onPress={() => void onConnectPress()}
              >
                {connected ? 'Disconnect' : 'Connect'}
              </Button>
            </CardBody>
          </Card>

          <Card className="border border-divider bg-content1/40 shadow-none">
            <CardBody className="flex flex-col gap-6 p-5">
              <div>
                <div className="mb-3 flex items-center justify-between">
                  <span className="text-sm font-semibold">Profile</span>
                  <span className="font-mono text-[11px] uppercase tracking-wider text-default-400">
                    {mode}
                  </span>
                </div>
                <RadioGroup
                  aria-label="Audio profile"
                  orientation="horizontal"
                  value={mode}
                  onValueChange={(value) => void onModeChange(value)}
                  isDisabled={needsToken}
                  classNames={{
                    base: 'w-full',
                    wrapper: 'flex w-full gap-1 rounded-2xl bg-content2/70 p-1',
                  }}
                >
                  {MODES.map((m) => (
                    <Radio
                      key={m}
                      value={m}
                      classNames={{
                        base:
                          'flex-1 cursor-pointer justify-center rounded-xl px-2 py-2 transition-colors data-[selected=true]:bg-primary data-[selected=true]:text-primary-foreground',
                        control: 'hidden',
                        label: 'flex w-full flex-col items-center gap-0.5 text-center',
                      }}
                    >
                      <span className="text-sm font-medium leading-tight">{m}</span>
                      <span className="font-mono text-[11px] leading-tight opacity-70">{MODE_SUB[m]}</span>
                    </Radio>
                  ))}
                </RadioGroup>
              </div>

              <div>
                <div className="mb-1 flex items-center justify-between">
                  <span className="text-sm font-semibold">Volume</span>
                  <output className="font-mono text-sm text-default-400">{volumePct}%</output>
                </div>
                <Slider
                  aria-label="Volume"
                  minValue={0}
                  maxValue={100}
                  step={1}
                  value={volumePct}
                  onChange={onVolumeChange}
                  isDisabled={needsToken}
                />
              </div>

              <div className="border-t border-divider pt-5">
                <div className="flex items-center justify-between gap-4">
                  <div>
                    <p className="text-sm font-semibold">Background audio</p>
                    <p className="mt-0.5 text-xs leading-relaxed text-default-400">
                      Keep playing when this tab is backgrounded
                    </p>
                  </div>
                  <Switch
                    aria-label="Background audio"
                    color="primary"
                    isSelected={bgToggle}
                    isDisabled={needsToken || bgBusy}
                    onValueChange={(on) => void onBackgroundToggle(on)}
                  />
                </div>
              </div>
            </CardBody>
          </Card>

          <Card className="border border-divider bg-content1/40 shadow-none">
            <CardBody className="grid grid-cols-3 divide-x divide-divider p-0">
              <div className="px-4 py-4">
                <p className="text-[11px] font-medium uppercase tracking-wider text-default-400">Clients</p>
                <p className="mt-1.5 font-mono text-base leading-tight">{statusData ? statusData.clients : '—'}</p>
              </div>
              <div className="px-4 py-4">
                <p className="text-[11px] font-medium uppercase tracking-wider text-default-400">Dropped</p>
                <p className="mt-1.5 font-mono text-base leading-tight">{dropped ?? '—'}</p>
              </div>
              <div className="px-4 py-4">
                <p className="text-[11px] font-medium uppercase tracking-wider text-default-400">Format</p>
                <p className="mt-1.5 font-mono text-[13px] leading-snug">{formatText}</p>
              </div>
            </CardBody>
          </Card>

          <p className="mt-1 text-center text-xs text-default-400">Audio stays on your local network.</p>
        </main>
      </div>
    </div>
  );
}
