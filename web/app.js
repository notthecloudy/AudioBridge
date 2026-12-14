const stateEl = document.querySelector('#state');
const stateText = stateEl.querySelector('span:last-child');
const connect = document.querySelector('#connect');
const connectText = connect.querySelector('span:last-child');
const hint = document.querySelector('#hint');
const visualizer = document.querySelector('.visualizer');
const volume = document.querySelector('#volume');
const volumeValue = document.querySelector('#volume-value');
const backgroundToggle = document.querySelector('#background-audio');
const bass = document.querySelector('#bass');
const profileBadge = document.querySelector('#profile-badge');
const presets = [...document.querySelectorAll('[data-mode]')];
const urlToken = new URLSearchParams(location.search).get('token');
let token = urlToken || localStorage.getItem('audiobridge-token');
if (urlToken) {
  localStorage.setItem('audiobridge-token', urlToken);
  history.replaceState({}, '', location.pathname + location.hash);
}
let pairingUrl;
let authOpen = false;
const authHeaders = () => (token ? { authorization: `Bearer ${token}` } : {});
let socket = null;
let peer = null;
let audio = null;
let audioContext = null;
let gainNode = null;
let bassFilter = null;
let limiter = null;
let mediaSource = null;
let receiver = null;
let elementOnly = false;
let backgroundAudio = false;
let backgroundAudioBusy = false;
let backgroundAbort = null;
let backgroundWatchdog = null;
let playbackStream = null;
let reconnectTimer = null;
let metricsTimer = null;
let disconnectTimer = null;
let installPrompt = null;
let attempts = 0;

const JITTER_TARGETS = { Low: 20, Balanced: 40, Music: 60 };
const jitterTarget = (mode) => JITTER_TARGETS[mode] ?? JITTER_TARGETS.Balanced;
const applyJitterTarget = (mode) => {
  const targetMs = jitterTarget(mode);
  if (!receiver) return targetMs;
  if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = targetMs;
  if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = targetMs / 1000;
  return targetMs;
};

const setState = (text, live = false) => {
  stateText.textContent = text;
  stateEl.querySelector('.dot').classList.toggle('live', live);
  visualizer.classList.toggle('live', live);
};
const wsUrl = () => `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws${token ? `?token=${encodeURIComponent(token)}` : ''}`;
const send = (message) => { if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message)); };
const setPreset = (mode) => {
  presets.forEach((button) => button.classList.toggle('selected', button.dataset.mode === mode));
  profileBadge.textContent = mode === 'Low' ? 'LOW LATENCY' : mode === 'Music' ? 'HI-FI' : 'BALANCED';
};
const setVolume = (value) => {
  const level = Number(value);
  volume.value = String(level);
  volumeValue.textContent = `${Math.round(level * 100)}%`;
  if ((elementOnly || backgroundAudio) && audio) audio.volume = level;
  if (gainNode && audioContext) gainNode.gain.setTargetAtTime(level, audioContext.currentTime, .025);
};

function cleanup() {
  if (reconnectTimer) { clearTimeout(reconnectTimer); reconnectTimer = null; }
  if (metricsTimer) { clearInterval(metricsTimer); metricsTimer = null; }
  if (disconnectTimer) { clearTimeout(disconnectTimer); disconnectTimer = null; }
  if (peer) { peer.ontrack = null; peer.onicecandidate = null; peer.onconnectionstatechange = null; peer.close(); peer = null; }
  if (socket) { socket.onclose = null; socket.close(); socket = null; }
  if (mediaSource) { mediaSource.disconnect(); mediaSource = null; }
  if (gainNode) { gainNode.disconnect(); gainNode = null; }
  if (bassFilter) { bassFilter.disconnect(); bassFilter = null; }
  if (limiter) { limiter.disconnect(); limiter = null; }
  receiver = null;
  if (backgroundAbort) { backgroundAbort.abort(); backgroundAbort = null; }
  if (backgroundWatchdog) { clearTimeout(backgroundWatchdog); backgroundWatchdog = null; }
  backgroundAudio = false;
  // Keep the single shared element in the DOM (paused, src cleared): both
  // playback paths reuse it, and iOS only keeps a persistent in-DOM element
  // eligible to continue through lock/background.
  if (audio) { audio.pause(); audio.srcObject = null; audio.src = ''; }
  elementOnly = false;
  playbackStream = null;
  visualizer.classList.remove('live');
}

function scheduleReconnect() {
  if (backgroundAudio || reconnectTimer || (!token && !authOpen)) return;
  const delay = Math.min(15000, 1000 * 2 ** attempts++);
  setState(`Reconnecting in ${Math.ceil(delay / 1000)}s…`);
  reconnectTimer = setTimeout(() => { reconnectTimer = null; cleanup(); open(); }, delay);
}

// A transient `disconnected` can recover on its own; only act if it is still down.
function checkDisconnected() {
  if (disconnectTimer) return;
  disconnectTimer = setTimeout(() => {
    disconnectTimer = null;
    if (peer?.connectionState === 'disconnected') scheduleReconnect();
  }, 2000);
}

function onPeerState() {
  const connectionState = peer?.connectionState;
  if (connectionState === 'failed' || connectionState === 'closed') {
    if (disconnectTimer) { clearTimeout(disconnectTimer); disconnectTimer = null; }
    scheduleReconnect();
  } else if (connectionState === 'disconnected') {
    checkDisconnected();
  }
}

async function updateMetrics() {
  try {
    const response = await fetch('/api/status', { cache: 'no-store', headers: authHeaders() });
    if (response.status === 401) { forgetToken(); return; }
    if (!response.ok) return;
    const data = await response.json();
    document.querySelector('#capture-status').textContent = data.capture ? `${data.format.sample_rate / 1000} kHz stereo` : 'Unavailable';
    document.querySelector('#client-count').textContent = `${data.clients} · ${(data.devices || []).map((device) => device.name).join(', ') || 'none'}`;
    document.querySelector('#bitrate').textContent = `${Math.round((data.pipeline?.encoded_bytes || 0) * 8 / Math.max(1, data.pipeline?.uptime_seconds || 1) / 1000)} kbps`;
    document.querySelector('#packet-stats').textContent = `${data.pipeline?.encoded_frames || 0} sent · ${data.capture_stats?.dropped_frames || 0} dropped`;
    document.querySelector('#audio-peak').textContent = data.capture_stats ? `${Math.round(data.capture_stats.peak * 100)}% peak` : '—';
    document.querySelector('#uptime').textContent = `${data.pipeline?.uptime_seconds || 0}s`;
    if (peer) {
      const reports = await peer.getStats();
      const inbound = [...reports.values()].find((report) => report.type === 'inbound-rtp' && report.kind === 'audio');
      if (receiver && JITTER_TARGETS[data.mode]) applyJitterTarget(data.mode);
      const jitterMs = Math.round((inbound?.jitter || 0) * 1000);
      document.querySelector('#network-stats').textContent = inbound ? `${inbound.packetsLost || 0} lost · ${jitterMs} ms` : 'Connected';
      const delayMs = inbound?.jitterBufferEmittedCount > 0 ? (inbound.jitterBufferDelay || 0) * 1000 / inbound.jitterBufferEmittedCount : 0;
      document.querySelector('#playout-delay').textContent = delayMs ? `${delayMs.toFixed(1)} ms` : '—';
    }
    setPreset(data.mode);
  } catch { /* reconnect logic owns transient failures */ }
}

async function prepareAudio(stream) {
  playbackStream = stream;
  audioContext ??= new (window.AudioContext || window.webkitAudioContext)();
  if (audioContext.state === 'suspended') await audioContext.resume().catch(() => {});
  if (!audio) {
    audio = new Audio();
    audio.autoplay = true;
    audio.playsInline = true;
  }
  // The element is only a media-session sink on iOS; it never reaches the graph.
  audio.muted = true;
  audio.volume = 1;
  audio.srcObject = stream;
  if (!elementOnly && !mediaSource) {
    try {
      mediaSource = audioContext.createMediaStreamSource(stream);
    } catch (error) {
      console.warn('AudioBridge: Web Audio source unavailable, using element playback.', error);
      elementOnly = true;
      mediaSource = null;
      audio.muted = false;
      audio.volume = Number(volume.value);
    if (!audio.parentNode) document.body.appendChild(audio);
    }
    if (mediaSource) {
      bassFilter = audioContext.createBiquadFilter();
      bassFilter.type = 'lowshelf';
      bassFilter.frequency.value = 180;
      limiter = audioContext.createDynamicsCompressor();
      limiter.threshold.value = -3;
      limiter.knee.value = 6;
      limiter.ratio.value = 4;
      limiter.attack.value = 0.003;
      limiter.release.value = 0.12;
      if (!gainNode) gainNode = audioContext.createGain();
      mediaSource.connect(bassFilter).connect(limiter).connect(gainNode).connect(audioContext.destination);
    }
  }
  setVolume(volume.value);
  await audio.play().catch(() => { hint.textContent = 'Tap Connect again to allow audio playback.'; });
  updateMediaSession();
}

async function primePlayback() {
  audioContext ??= new (window.AudioContext || window.webkitAudioContext)();
  if (audioContext.state === 'suspended') await audioContext.resume().catch(() => {});
  if (!audio) {
    audio = new Audio();
    audio.playsInline = true;
    audio.autoplay = true;
    audio.muted = true;
    audio.volume = 1;
  }
  if (!gainNode) {
    gainNode = audioContext.createGain();
    gainNode.gain.value = Number(volume.value);
    gainNode.connect(audioContext.destination);
  }
}

async function enableBackgroundAudio() {
  if (backgroundAudio || backgroundAudioBusy) return;
  backgroundAudioBusy = true;
  try {
    // Tear down the WebRTC path (peer connection, socket, audio graph).
    cleanup();
    backgroundAudio = true;
    localStorage.setItem('audiobridge-background', '1');
    backgroundToggle.checked = true;

    // Reuse the single shared element (created once by whichever path ran
    // first); a fresh element per toggle loses iOS lock-screen eligibility.
    if (!audio) audio = new Audio();
    const el = audio;
    const abort = new AbortController();
    backgroundAbort = abort;
    el.playsInline = true;
    el.setAttribute('playsinline', '');
    el.preload = 'auto';
    el.autoplay = false;
    el.srcObject = null;
    el.muted = false;
    el.volume = Number(volume.value);
    // Append once, before setting src: iOS will not start loading a
    // detached media element, and setting src starts the load immediately.
    if (!el.parentNode) document.body.appendChild(el);
    updateMediaSession();
    setMediaPlaybackState('playing');

    let playing = false;
    const describe = () => `code=${el.error?.code ?? 'none'}${el.error?.message ? ` (${el.error.message})` : ''} ready=${el.readyState} net=${el.networkState} paused=${el.paused}`;
    const fail = (message) => {
      abort.abort();
      if (backgroundWatchdog) { clearTimeout(backgroundWatchdog); backgroundWatchdog = null; }
      console.error('AudioBridge background audio failed:', describe());
      hint.textContent = message;
      setState('Connection error');
      try { el.pause(); el.removeAttribute('src'); el.srcObject = null; el.load(); } catch {}
      // Keep the shared element in the DOM for the next attempt; only the
      // playback state is torn down.
      setMediaPlaybackState('none');
      backgroundAudio = false;
      localStorage.setItem('audiobridge-background', '0');
      backgroundToggle.checked = false;
    };

    el.addEventListener('playing', () => {
      playing = true;
      if (backgroundWatchdog) { clearTimeout(backgroundWatchdog); backgroundWatchdog = null; }
      updateMediaSession();
      setMediaPlaybackState('playing');
    }, { signal: abort.signal });
    // iOS sometimes leaves the element paused at canplay despite play().
    el.addEventListener('canplay', () => {
      if (audio === el && el.paused) el.play().catch((error) => console.warn('AudioBridge background audio canplay play() retry failed:', error));
    }, { signal: abort.signal });
    el.addEventListener('error', () => {
      if (audio !== el || !backgroundAudio) return;
      console.error('AudioBridge background audio error event:', describe());
      // A stream that is actually playing survives a transient error event
      // on iOS (e.g. a range retry); only tear down when playback is down.
      if (playing && !el.paused && el.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA) {
        hint.textContent = `Background audio error (${describe()}); still playing.`;
        return;
      }
      fail(`Background audio stream failed (${describe()}). Tap to retry.`);
    }, { signal: abort.signal });

    el.src = token ? `/stream.mp3?token=${encodeURIComponent(token)}` : '/stream.mp3';

    // No playing/error within 10s means the stream stalled silently; fail
    // with diagnostics instead of leaving play() pending forever.
    backgroundWatchdog = setTimeout(() => {
      backgroundWatchdog = null;
      if (audio !== el || !backgroundAudio || playing) return;
      fail(`Background audio stalled (${describe()}). Tap to retry.`);
    }, 10000);

    try {
      await el.play();
    } catch (error) {
      console.error('AudioBridge background audio play() failed:', error, describe());
      if (audio !== el || !backgroundAudio) return; // already torn down; keep first hint
      if (!(!el.paused && el.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA)) {
        fail(`Could not start background audio (${error?.name ?? 'Error'}: ${error?.message ?? error}; ${describe()}). Tap to retry.`);
        return;
      }
      // play() rejected (interrupted) but the element is playing; keep it.
    }
    if (audio !== el || !backgroundAudio) return;

    setState('Background audio', true);
    connectText.textContent = 'Connect';
    hint.textContent = 'Background audio keeps playing when this tab is backgrounded.';
  } finally {
    backgroundAudioBusy = false;
  }
}

async function disableBackgroundAudio() {
  if (backgroundAudioBusy) return;
  if (!backgroundAudio) {
    localStorage.setItem('audiobridge-background', '0');
    backgroundToggle.checked = false;
    return;
  }
  backgroundAudioBusy = true;
  try {
    if (backgroundAbort) { backgroundAbort.abort(); backgroundAbort = null; }
    if (backgroundWatchdog) { clearTimeout(backgroundWatchdog); backgroundWatchdog = null; }
    if (audio) {
      const el = audio;
      try { el.pause(); el.removeAttribute('src'); el.srcObject = null; el.load(); } catch {}
      // Element stays in the DOM and referenced: shared with the WebRTC
      // path and the next background enable.
    }
    setMediaPlaybackState('none');
    backgroundAudio = false;
    localStorage.setItem('audiobridge-background', '0');
    backgroundToggle.checked = false;

    // Restore the muted media-session sink and re-establish WebRTC.
    await primePlayback();
    if (token || authOpen) open();
  } finally {
    backgroundAudioBusy = false;
  }
}

function setMediaPlaybackState(state) {
  if (!('mediaSession' in navigator)) return;
  try { navigator.mediaSession.playbackState = state; } catch { /* older Safari may reject the value */ }
}

function updateMediaSession() {
  if (!('mediaSession' in navigator)) return;
  navigator.mediaSession.metadata = new MediaMetadata({ title: 'AudioBridge', artist: 'Local audio receiver', album: 'AudioBridge' });
  // The element is muted, so the context is what actually starts and stops the graph.
  const play = () => { audioContext?.resume().catch(() => {}); audio?.play().catch(() => {}); };
  const pause = () => { audio?.pause(); audioContext?.suspend().catch(() => {}); };
  for (const [action, handler] of [['play', play], ['pause', pause]]) {
    try { navigator.mediaSession.setActionHandler(action, handler); } catch { /* action is optional on some browsers */ }
  }
}

async function negotiate(message) {
  if (message.type === 'hello') {
    setPreset(message.mode || 'Balanced');
    await primePlayback();
    peer = new RTCPeerConnection({ iceServers: [] });
    const transceiver = peer.addTransceiver('audio', { direction: 'recvonly' });
    receiver = transceiver.receiver;
    applyJitterTarget(message.mode || 'Balanced');
    send({ type: 'device', name: localStorage.getItem('audiobridge-device-name') || `${navigator.platform || 'Browser'} receiver` });
    peer.onicecandidate = (event) => { if (event.candidate) send({ type: 'ice', candidate: event.candidate.toJSON() }); };
    peer.ontrack = (event) => { void prepareAudio(event.streams[0]); attempts = 0; setState('Connected', true); connectText.textContent = 'Disconnect'; };
    peer.onconnectionstatechange = onPeerState;
    const offer = await peer.createOffer();
    await peer.setLocalDescription(offer);
    send({ type: 'offer', sdp: offer.sdp || '' });
  } else if (message.type === 'answer' && peer) {
    await peer.setRemoteDescription({ type: 'answer', sdp: message.sdp });
  } else if (message.type === 'ice' && peer && message.candidate) {
    await peer.addIceCandidate(message.candidate).catch(() => {});
  }
}

function open() {
  if (backgroundAudio) return;
  setState('Connecting…');
  socket = new WebSocket(wsUrl());
  socket.onopen = () => { hint.textContent = 'Audio is streamed directly over your local network.'; metricsTimer = setInterval(updateMetrics, 2000); };
  socket.onmessage = (event) => { try { void negotiate(JSON.parse(event.data)); } catch { setState('Invalid bridge response'); } };
  socket.onerror = () => setState('Connection error');
  socket.onclose = async () => {
    if (connectText.textContent === 'Connect') { setState('Disconnected'); return; }
    await updateMetrics();
    if (!token && !authOpen) return;
    scheduleReconnect();
  };
}

function showView(viewId) {
  document.querySelectorAll('.view').forEach((view) => { view.hidden = view.id !== viewId; view.classList.toggle('active', view.id === viewId); });
  document.querySelectorAll('.nav-item').forEach((item) => item.classList.toggle('active', item.dataset.view === viewId));
}

function forgetToken() {
  token = null;
  localStorage.removeItem('audiobridge-token');
  if (new URLSearchParams(location.search).has('token')) history.replaceState({}, '', location.pathname + location.hash);
  pairingUrl = location.href;
  cleanup();
  connect.disabled = true;
  connectText.textContent = 'Connect';
  setState('Pairing needed');
  hint.textContent = 'This device is not paired. Open the pairing link from the bridge log.';
}

async function boot() {
  pairingUrl = token ? `${location.origin}/?token=${encodeURIComponent(token)}` : `${location.origin}/`;
  try {
    const response = await fetch('/api/status', { cache: 'no-store', headers: authHeaders() });
    if (response.status === 401) { forgetToken(); return; }
    if (!response.ok) throw new Error('status unavailable');
    const data = await response.json();
    authOpen = data.auth_required === false;
    connect.disabled = false;
    setPreset(data.mode);
    setState(data.capture ? 'Ready' : 'Bridge online · capture unavailable');
    hint.textContent = authOpen ? 'No pairing needed (no-auth mode). Tap Connect.' : 'This device is paired locally.';
    await updateMetrics();
  } catch {
    connect.disabled = false;
    setState('Bridge unavailable');
    hint.textContent = 'Make sure the AudioBridge daemon is running, then retry.';
  }
}

connect.onclick = async () => {
  if (socket?.readyState === WebSocket.OPEN || peer) { cleanup(); setState('Disconnected'); connectText.textContent = 'Connect'; return; }
  cleanup();
  await primePlayback();
  open();
};
volume.oninput = () => { setVolume(volume.value); send({ type: 'volume', value: Number(volume.value) }); };
backgroundToggle.checked = localStorage.getItem('audiobridge-background') === '1';
backgroundToggle.addEventListener('change', async () => {
  if (backgroundToggle.checked) {
    localStorage.setItem('audiobridge-background', '1');
    await enableBackgroundAudio();
    if (!backgroundAudio) backgroundToggle.checked = false;
  } else {
    localStorage.setItem('audiobridge-background', '0');
    await disableBackgroundAudio();
  }
});
bass.oninput = () => { if (bassFilter) bassFilter.gain.value = Number(bass.value); };
presets.forEach((button) => button.addEventListener('click', async () => {
  const mode = button.dataset.mode;
  const previous = presets.find((item) => item.classList.contains('selected'))?.dataset.mode || mode;
  try {
    const response = await fetch('/api/settings', {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...authHeaders() },
      body: JSON.stringify({ mode }),
    });
    if (response.status === 401) { forgetToken(); return; }
    if (!response.ok) throw new Error('settings rejected');
    setPreset(mode);
    hint.textContent = `Mode set to ${mode}.`;
  } catch {
    setPreset(previous);
    hint.textContent = 'Could not change mode. Check the bridge and retry.';
  }
}));
document.querySelectorAll('.nav-item').forEach((item) => item.addEventListener('click', () => showView(item.dataset.view)));
const deviceName = document.querySelector('#device-name');
deviceName.value = localStorage.getItem('audiobridge-device-name') || '';
deviceName.onchange = () => localStorage.setItem('audiobridge-device-name', deviceName.value.trim().slice(0, 48));
document.querySelector('#copy-link').onclick = async () => { await navigator.clipboard?.writeText(pairingUrl); document.querySelector('#settings-note').textContent = 'Pairing link copied.'; };
document.querySelector('#install-app').onclick = async () => { if (!installPrompt) { document.querySelector('#settings-note').textContent = 'Use your browser menu to add AudioBridge to the home screen.'; return; } installPrompt.prompt(); installPrompt = null; };
window.addEventListener('beforeinstallprompt', (event) => { event.preventDefault(); installPrompt = event; });
document.addEventListener('visibilitychange', async () => {
  if (document.visibilityState !== 'visible' || !audioContext) return;
  if (audioContext.state === 'suspended') await audioContext.resume();
  if (playbackStream && audio?.paused) await audio.play().catch(() => {});
  if (peer?.connectionState === 'failed') scheduleReconnect();
  else if (peer?.connectionState === 'disconnected') checkDisconnected();
});
window.addEventListener('pageshow', async () => {
  if (audioContext?.state === 'suspended') await audioContext.resume();
  if (playbackStream && audio?.paused) await audio.play().catch(() => {});
});
if ('serviceWorker' in navigator) window.addEventListener('load', () => navigator.serviceWorker.register('/sw.js').catch(() => {}));
setVolume(volume.value);
bass.oninput();
boot();
