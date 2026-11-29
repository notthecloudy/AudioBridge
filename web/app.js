const stateEl = document.querySelector('#state');
const stateText = stateEl.querySelector('span:last-child');
const connect = document.querySelector('#connect');
const connectText = connect.querySelector('span:last-child');
const hint = document.querySelector('#hint');
const visualizer = document.querySelector('.visualizer');
const volume = document.querySelector('#volume');
const volumeValue = document.querySelector('#volume-value');
const bass = document.querySelector('#bass');
const profileBadge = document.querySelector('#profile-badge');
const presets = [...document.querySelectorAll('[data-mode]')];
let token = new URLSearchParams(location.search).get('token') || localStorage.getItem('audiobridge-token');
if (new URLSearchParams(location.search).get('token')) localStorage.setItem('audiobridge-token', token);
let socket = null;
let peer = null;
let audio = null;
let audioContext = null;
let gainNode = null;
let bassFilter = null;
let limiter = null;
let mediaSource = null;
let receiver = null;
let lastJitter = 0;
let driftIntegral = 0;
let driftCorrection = 1;
let playbackStream = null;
let reconnectTimer = null;
let metricsTimer = null;
let installPrompt = null;
let attempts = 0;
let pairingUrl = location.href;

const setState = (text, live = false) => {
  stateText.textContent = text;
  stateEl.querySelector('.dot').classList.toggle('live', live);
  visualizer.classList.toggle('live', live);
};
const wsUrl = () => `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws?token=${encodeURIComponent(token)}`;
const send = (message) => { if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message)); };
const setPreset = (mode) => {
  presets.forEach((button) => button.classList.toggle('selected', button.dataset.mode === mode));
  profileBadge.textContent = mode === 'Low' ? 'LOW LATENCY' : mode === 'Music' ? 'HI-FI' : 'BALANCED';
};
const setVolume = (value) => {
  const level = Number(value);
  volume.value = String(level);
  volumeValue.textContent = `${Math.round(level * 100)}%`;
  if (audio) audio.volume = level;
  if (gainNode && audioContext) gainNode.gain.setTargetAtTime(level, audioContext.currentTime, .025);
};

function cleanup() {
  if (reconnectTimer) { clearTimeout(reconnectTimer); reconnectTimer = null; }
  if (metricsTimer) { clearInterval(metricsTimer); metricsTimer = null; }
  if (peer) { peer.ontrack = null; peer.onicecandidate = null; peer.close(); peer = null; }
  if (socket) { socket.onclose = null; socket.close(); socket = null; }
  if (mediaSource) { mediaSource.disconnect(); mediaSource = null; }
  if (gainNode) { gainNode.disconnect(); gainNode = null; }
  if (bassFilter) { bassFilter.disconnect(); bassFilter = null; }
  if (limiter) { limiter.disconnect(); limiter = null; }
  receiver = null;
  if (audio) { audio.pause(); audio.srcObject = null; audio = null; }
  playbackStream = null;
  driftIntegral = 0;
  driftCorrection = 1;
  visualizer.classList.remove('live');
}

function scheduleReconnect() {
  if (reconnectTimer || !token) return;
  const delay = Math.min(15000, 1000 * 2 ** attempts++);
  setState(`Reconnecting in ${Math.ceil(delay / 1000)}s…`);
  reconnectTimer = setTimeout(() => { reconnectTimer = null; open(); }, delay);
}

async function updateMetrics() {
  try {
    const response = await fetch('/api/status', { cache: 'no-store' });
    if (!response.ok) return;
    const data = await response.json();
    pairingUrl = data.pairing_url || pairingUrl;
    document.querySelector('#capture-status').textContent = data.capture ? `${data.format.sample_rate / 1000} kHz stereo` : 'Unavailable';
    document.querySelector('#client-count').textContent = `${data.clients} · ${(data.devices || []).map((device) => device.name).join(', ') || 'none'}`;
    document.querySelector('#bitrate').textContent = `${Math.round((data.pipeline?.encoded_bytes || 0) * 8 / Math.max(1, data.pipeline?.uptime_seconds || 1) / 1000)} kbps`;
    document.querySelector('#packet-stats').textContent = `${data.pipeline?.encoded_frames || 0} sent · ${data.capture_stats?.dropped_frames || 0} dropped`;
    document.querySelector('#audio-peak').textContent = data.capture_stats ? `${Math.round(data.capture_stats.peak * 100)}% peak` : '—';
    document.querySelector('#uptime').textContent = `${data.pipeline?.uptime_seconds || 0}s`;
    if (peer) {
      const reports = await peer.getStats();
      const inbound = [...reports.values()].find((report) => report.type === 'inbound-rtp' && report.kind === 'audio');
      if (inbound && receiver) {
        const jitterMs = (inbound.jitter || 0) * 1000;
        const reportedDelayMs = inbound.jitterBufferEmittedCount > 0
          ? (inbound.jitterBufferDelay || 0) * 1000 / inbound.jitterBufferEmittedCount
          : 0;
        const targetMs = Math.min(120, Math.max(20, 25 + jitterMs * 2));
        if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = targetMs;
        if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = targetMs / 1000;
        if (reportedDelayMs > 0) {
          const errorMs = Math.max(-30, Math.min(30, reportedDelayMs - targetMs));
          driftIntegral = Math.max(-100, Math.min(100, driftIntegral + errorMs * 0.02));
          const proportional = errorMs * 0.000015;
          driftCorrection = Math.max(0.999, Math.min(1.001, 1 + proportional + driftIntegral * 0.000001));
          if (audio) audio.playbackRate = driftCorrection;
        }
        lastJitter = jitterMs;
      }
      document.querySelector('#network-stats').textContent = inbound ? `${inbound.packetsLost || 0} lost · ${Math.round(inbound.jitter * 1000 || 0)} ms · adaptive` : 'Connected';
      const delayMs = inbound?.jitterBufferEmittedCount > 0 ? (inbound.jitterBufferDelay || 0) * 1000 / inbound.jitterBufferEmittedCount : 0;
      document.querySelector('#playout-delay').textContent = delayMs ? `${delayMs.toFixed(1)} ms` : '—';
    }
    setPreset(data.mode);
  } catch { /* reconnect logic owns transient failures */ }
}

async function prepareAudio(stream) {
  playbackStream = stream;
  audio = audio || new Audio();
  audio.autoplay = true;
  audio.playsInline = true;
  audio.muted = false;
  audio.volume = 0;
  audio.srcObject = stream;
  if (!mediaSource) mediaSource = audioContext.createMediaStreamSource(stream);
  if (!bassFilter) {
    bassFilter = audioContext.createBiquadFilter();
    bassFilter.type = 'lowshelf';
    bassFilter.frequency.value = 180;
  }
  if (!limiter) {
    limiter = audioContext.createDynamicsCompressor();
    limiter.threshold.value = -3;
    limiter.knee.value = 6;
    limiter.ratio.value = 4;
    limiter.attack.value = 0.003;
    limiter.release.value = 0.12;
  }
  if (!gainNode) gainNode = audioContext.createGain();
  mediaSource.connect(bassFilter).connect(limiter).connect(gainNode).connect(audioContext.destination);
  setVolume(volume.value);
  await audio.play().catch(() => { hint.textContent = 'Tap Connect again to allow audio playback.'; });
  updateMediaSession();
}

async function primePlayback() {
  audioContext ??= new (window.AudioContext || window.webkitAudioContext)();
  if (audioContext.state === 'suspended') await audioContext.resume();
  audio = audio || new Audio();
  audio.playsInline = true;
  audio.autoplay = true;
  audio.muted = false;
  audio.volume = 0;
  if (!gainNode) {
    gainNode = audioContext.createGain();
    gainNode.gain.value = Number(volume.value);
    gainNode.connect(audioContext.destination);
  }
}

function updateMediaSession() {
  if (!('mediaSession' in navigator)) return;
  navigator.mediaSession.metadata = new MediaMetadata({ title: 'AudioBridge', artist: 'Local audio receiver', album: 'AudioBridge' });
  for (const [action, handler] of [['play', () => audio?.play()], ['pause', () => audio?.pause()]]) {
    try { navigator.mediaSession.setActionHandler(action, handler); } catch { /* action is optional on some browsers */ }
  }
}

async function negotiate(message) {
  if (message.type === 'hello') {
    setPreset(message.mode || 'Music');
    await primePlayback();
    peer = new RTCPeerConnection({ iceServers: [] });
    const transceiver = peer.addTransceiver('audio', { direction: 'recvonly' });
    receiver = transceiver.receiver;
    const jitterTarget = message.mode === 'Low' ? 20 : message.mode === 'Music' ? 60 : 40;
    if ('jitterBufferTarget' in receiver) receiver.jitterBufferTarget = jitterTarget;
    if ('playoutDelayHint' in receiver) receiver.playoutDelayHint = jitterTarget / 1000;
    send({ type: 'device', name: localStorage.getItem('audiobridge-device-name') || `${navigator.platform || 'Browser'} receiver` });
    peer.onicecandidate = (event) => { if (event.candidate) send({ type: 'ice', candidate: event.candidate.toJSON() }); };
    peer.ontrack = (event) => { void prepareAudio(event.streams[0]); attempts = 0; setState('Connected', true); connectText.textContent = 'Disconnect'; };
    peer.onconnectionstatechange = () => { if (['failed', 'disconnected', 'closed'].includes(peer.connectionState)) scheduleReconnect(); };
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
  if (!token) {
    setState('Pairing needed');
    hint.textContent = 'Open the full pairing URL from the bridge log, including ?token=…';
    return;
  }
  cleanup();
  setState('Connecting…');
  socket = new WebSocket(wsUrl());
  socket.onopen = () => { hint.textContent = 'Audio is streamed directly over your local network.'; metricsTimer = setInterval(updateMetrics, 2000); };
  socket.onmessage = (event) => { try { void negotiate(JSON.parse(event.data)); } catch { setState('Invalid bridge response'); } };
  socket.onerror = () => setState('Connection error');
  socket.onclose = () => { if (connectText.textContent !== 'Connect') scheduleReconnect(); else setState('Disconnected'); };
}

function showView(viewId) {
  document.querySelectorAll('.view').forEach((view) => { view.hidden = view.id !== viewId; view.classList.toggle('active', view.id === viewId); });
  document.querySelectorAll('.nav-item').forEach((item) => item.classList.toggle('active', item.dataset.view === viewId));
}

async function boot() {
  try {
    const response = await fetch('/api/status', { cache: 'no-store' });
    if (!response.ok) throw new Error('status unavailable');
    const data = await response.json();
    pairingUrl = data.pairing_url || location.href;
    const advertisedToken = new URL(pairingUrl, location.href).searchParams.get('token');
    if (!token && advertisedToken) {
      token = advertisedToken;
      localStorage.setItem('audiobridge-token', token);
    }
    connect.disabled = false;
    setPreset(data.mode);
    setState(data.capture ? 'Ready' : 'Bridge online · capture unavailable');
    hint.textContent = token ? 'This device is paired locally.' : 'Open the full pairing URL printed by the daemon, including its token.';
    await updateMetrics();
  } catch {
    connect.disabled = false;
    setState('Bridge unavailable');
    hint.textContent = 'Make sure the AudioBridge daemon is running, then retry.';
  }
}

connect.onclick = async () => {
  if (socket?.readyState === WebSocket.OPEN || peer) { cleanup(); setState('Disconnected'); connectText.textContent = 'Connect'; return; }
  await primePlayback();
  open();
};
volume.oninput = () => { setVolume(volume.value); send({ type: 'volume', value: Number(volume.value) }); };
bass.oninput = () => { if (bassFilter) bassFilter.gain.value = Number(bass.value); };
presets.forEach((button) => button.addEventListener('click', async () => { setPreset(button.dataset.mode); await fetch('/api/settings', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ mode: button.dataset.mode }) }); }));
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
  if (peer?.connectionState === 'disconnected' || peer?.connectionState === 'failed') scheduleReconnect();
});
window.addEventListener('pageshow', async () => {
  if (audioContext?.state === 'suspended') await audioContext.resume();
  if (playbackStream && audio?.paused) await audio.play().catch(() => {});
});
if ('serviceWorker' in navigator) window.addEventListener('load', () => navigator.serviceWorker.register('/sw.js').catch(() => {}));
setVolume(volume.value);
bass.oninput();
boot();
