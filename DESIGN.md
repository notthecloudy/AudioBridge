# AudioBridge Receiver Design System

> **Superseded for architecture.** This file is a visual-reference note only.
> The source of truth for architecture, transports, phasing, and acceptance is
> [`docs/superpowers/specs/2026-11-28-audiobridge-next-design.md`](docs/superpowers/specs/2026-11-28-audiobridge-next-design.md).
> When the two disagree, the spec wins.

## 1. Product intent

The receiver is a one-tap, mobile-first control surface for listening to a trusted local AudioBridge stream. Playback stays visually calm and immediately understandable while diagnostics and tuning controls remain available without dominating the primary action.

## 2. Shipped tokens

The web receiver shipped as a monochrome black theme. These are the values in `web/styles.css` and `web/index.html`:

- Background: `#050505` (`--bg`; also the `theme-color` meta).
- Surface: `#111` (`--surface`), `#0a0a0a` (`--surface-deep`) — flat panels, no translucency, no blur, no glass.
- Border/divider: `#242424` (`--line`), `#1c1c1c` (`--line-soft`).
- Text: `#f5f5f5` (`--text`); muted text `#9a9a9a` (`--muted`).
- Accent: none. No green accent, no glass/blur, no sound orb, no ambient blobs. Panels are flat `#111`; one card uses a near-black vertical gradient (`#141414` → `#0e0e0e` → `#0b0b0b`). The live state is a white `#fff` dot (with a faint white halo) plus a text label, and live visualizer bars are `#f5f5f5`.
- Primary action: near-white fill with `#050505` content, used sparingly.
- Shape: `24px` cards (`--radius`), `14px` controls (`--radius-sm`), `22px` sheets, `999px` pills and the primary button.
- Spacing: 4px base; card padding 18–22px; section gap 18–28px.
- Motion: opacity/transform only; reconnect and live states communicate status, not decoration.

## 3. Typography

System sans stack, with a display face for headings. Brand is 16px/600 with `-.03em` tracking. The Listen hero is `clamp(42px, 12vw, 50px)` at weight 300. Section labels are 10px uppercase with `.16em` tracking. Diagnostics use a compact monospace face for numeric values. State is never communicated by color alone.

## 4. Primitives

- `brand`: product mark and name.
- `connection-status`: white dot, text, and live label.
- `visualizer`: a row of thin white bars that animate only while live.
- `primary-action`: connect/disconnect button with disabled state.
- `preset-control`: three mutually exclusive audio profiles (Low 10 ms, Balanced 20 ms, Music 20 ms).
- `meter`: native range input for volume, default 100%.
- `diagnostics`: collapsible metrics list with stable labels.
- `device-list`: current local browser/device connections.
- `bottom-nav`: native-style Listen, Health, and Settings tabs.
- `pwa-shell`: installable app shell with icon and offline UI cache.

## 5. Responsive behavior

Fluid up to a 520px shell, padded for safe areas on narrow mobile widths. The bottom navigation stays thumb-reachable and the active view crossfades upward. Controls stack vertically. Diagnostics values may wrap; labels stay readable.

## 6. Accessibility

All controls have visible labels, keyboard focus, and text alternatives. Live state is text plus a dot. The diagnostics disclosure is a native button. Motion respects `prefers-reduced-motion`. Range controls keep native keyboard and touch behavior.

## 7. Motion rules

Connection transitions use a short opacity/transform change. Reconnect backoff is communicated in text. No decorative animation runs while disconnected. Reduced-motion users receive the same state information without animation.

## 8. Accepted debt

- The browser WebRTC surface depends on browser autoplay and platform background-audio policies.
- Windows and macOS capture adapters require physical platform validation and are not represented as complete.
