# AudioBridge Receiver Design System

## 0. Research Log

- Existing product surface reviewed from `web/index.html`, `web/app.js`, and `web/styles.css`.
- Direction selected with the user: preserve the current glass-style receiver while formalizing and refining it.
- No external reference packet was supplied; tokens below are derived from the existing product surface and its local-first audio purpose.

## 1. Product intent

The receiver is a one-tap, mobile-first control surface for listening to a trusted local AudioBridge stream. Playback must remain visually calm and immediately understandable while diagnostics and tuning controls stay available without dominating the primary action.

## 2. Tokens

- Background: `#f5f5f7` light, `#111113` dark.
- Surface: translucent white/black with a `28px` blur and a `1px` translucent border.
- Text: `#17171a` light, `#f5f5f7` dark; muted text uses 60% contrast.
- Accent: black/near-white primary action; green `#22b35d` means live only.
- Spacing: 4px base; card padding 22–28px; section gap 20–28px.
- Shape: 14px controls, 16px buttons, 32px primary card, pill status badges.
- Motion: opacity/transform only; reconnect and live states communicate status, not decoration.

## 3. Typography

Use the system sans stack. The product name is 23px, weight 650, tight tracking. Labels are 12–13px. Diagnostics use a compact monospace face for numeric values. Never rely on color alone to communicate state.

## 4. Primitives

- `brand`: product mark and name.
- `connection-status`: dot, text, and live state.
- `primary-action`: connect/disconnect button with disabled state.
- `preset-control`: three mutually exclusive audio profiles.
- `meter`: native range input for volume.
- `diagnostics`: collapsible metrics list with stable labels.
- `device-list`: current local browser/device connections.
- `bottom-nav`: native-style Listen, Health, and Settings tabs.
- `pwa-shell`: installable app shell with icon and offline UI cache.

## 5. Responsive behavior

The app shell is fluid up to 520px and padded for safe areas on narrow mobile widths. The bottom navigation remains thumb-reachable and the active view crossfades upward. Controls stack vertically. Diagnostics values may wrap but labels must remain readable.

## 6. Accessibility

All controls have visible labels, keyboard focus, and text alternatives. Live state is represented by text as well as the green dot. The diagnostics disclosure is a native button. Motion respects `prefers-reduced-motion`. Range controls retain native keyboard and touch behavior.

## 7. Motion rules

Connection transitions use a short opacity/transform change. The sound orb and visualizer animate only while the stream is connected or negotiating. Reconnect backoff is communicated in text. No decorative animation runs while disconnected. Reduced-motion users receive the same state information without animation.

## 8. Accepted debt

- The browser WebRTC surface remains dependent on browser autoplay and platform background-audio policies.
- Native Windows and macOS capture adapters require physical platform validation and are not represented as complete by this design contract.
