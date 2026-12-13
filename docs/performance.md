# Streaming render performance

How Michelle keeps CPU flat while a provider streams, what each piece of the
pipeline is allowed to cost, and how to measure before changing any of it.
This encodes the results of the 2026-08-16 streaming investigation, which took
sustained streaming CPU from 40–60% to under ~10% average (debug build) across
text and fast-reasoning streams.

The one-line model: **CPU ≈ redraw rate × visible element count.** GPUI
rebuilds and lays out every visible element on every frame a view renders —
[`list()`](https://github.com/zed-industries/zed) re-renders and `layout_as_root`s
every visible row per frame, cached heights only spare the overdraw — so every
rule below either bounds how often frames happen or how much is visible inside
one.

## Who is allowed to cause a frame

A frame happens when an entity is notified, when `window.refresh()` is called,
or when something re-arms `request_animation_frame`. Each has a different
price:

| Trigger | Cost | Allowed users |
| --- | --- | --- |
| `cx.notify(view)` | Re-renders that view and its ancestors; **cached sibling panes replay** | The stream pump (per commit), the pulse clock, user-event handlers |
| `window.refresh()` | Re-renders everything and **bypasses every cached pane** | Genuine whole-window invalidation only: hover transitions, drags, theme |
| `request_animation_frame` | Display-rate (120 Hz) re-render of the current view for as long as it re-arms | Only while a user-initiated transition is moving. The [200 ms panel slide](../src/app/render.rs) gates pane fan-out (below). The [180 ms folder fold](../src/app/sidebar/fold.rs) requests frames from the sidebar pane alone. One mounted repeating `with_animation` pinned the window at 120 Hz for a whole turn (~36% CPU by itself). |

The root `Michelle` view re-renders on every frame regardless of what is dirty, so
it must stay thin: the sidebar, transcript, and right panel are `MichellePane`
islands ([src/app/shell.rs](../src/app/shell.rs)) embedded with GPUI's
`Entity::cached`. Each pane observes the root — any root notify still
re-renders every island, so caching can never show stale state — while a
notify targeted at one pane (the pulse clock leases `window.current_view()`)
rebuilds only that island and replays the rest.

The one exception to that fan-out is the 200 ms panel slide: its display-rate
root notifies would price every tick at a three-island rebuild, so while
`panels_sliding()` the observer skips the fan-out and the cached-view keys
decide instead — the sliding panel (its clip moves) and the transcript (its
bounds move) miss their caches and rebuild with fresh state anyway, while the
island nothing is moving replays. Updates born inside an island still land
mid-slide because a child notify dirties its ancestor pane without the
observer, and the slide's retirement schedules one ungated notify so any
root-state drift in a reused pane converges the frame after the slide ends. Two traps to know: gpui's
`mark_view_dirty` walks **ancestors only**, which is why panes must observe
the root rather than expect root notifies to reach them; and a cached pane
lays its content out **as a root**, so a `flex_1`-sized subtree collapses to
its zero flex basis without a `size_full` flex wrapper.

## The two cadences

Everything during a stream happens at one of two rates, and every change to
the pipeline must keep it that way:

**Commits, ≤ ~8.3 Hz.** Provider chunks queue for a full
`STREAM_FRAME_INTERVAL` (120 ms) and fold into one drain → one notify → one
tail remeasure ([src/app.rs](../src/app.rs),
[src/app/runtime.rs](../src/app/runtime.rs)).
Two hard-won rules:

- The pump timer must **not** race the wake channel. It used to, which made
  the notify rate equal the provider's chunk rate.
- Every *streaming* delta kind must set the flags that route the pump onto the
  `StreamFrame` schedule. `ReasoningDelta` originally did not set
  `markdown_changed`, so a reasoning-only drain reported `Idle`, the pump went
  back to sleeping on the wake channel, and every fast thinking chunk woke it
  for an immediate drain-and-notify — **40+ commits and full re-renders per
  second**, sailing straight past the floor. Fast thinking hitting 40% CPU
  while text streamed at 10% was this one flag.

**Pulse ticks, ≤ 60 Hz.** All repeating animation rides the shared
self-parking clock in [src/ui/primitives/motion.rs](../src/ui/primitives/motion.rs): loaders read
a phase from a shared epoch, leases expire 300 ms after the loader last
painted, and the clock parks when no leases remain. Never use
`with_animation(...).repeat()` — it re-arms `request_animation_frame` every
display frame. A view's whole subtree rebuilds per tick, so cadence is priced
per *view*, not per animation: fixed-spoke spinners use ≈ 30 Hz, while
`spinner_slow` uses every fourth tick (≈ 15 Hz). Other pulses and
`pulse_lease` retain ≈ 30 Hz; `pulse_lease_slow` and `Pulse::every(2)` use
≈ 15 Hz for loaders mounted on expensive surfaces — the working dots set the
transcript pane's tick floor for the entire turn. Strides re-establish on
every tick (a lease's stride resets after it fires); an earlier version kept
the minimum stride forever, so one full-rate lease permanently dragged its
pane back to 30 Hz.

The veil dissolve is a pulse-clock client like everything else: the message
veil at ≈ 30 Hz, the reasoning veil at ≈ 15 Hz, both leasing
`window.current_view()` so a dissolve only rebuilds the island that hosts it.

**Overlay scrollbars are the classic violator of both cadences.** A streaming
surface moves its content every commit, so the bar sits in its reveal hold for
the whole turn — and the hold is constant-opacity, needing zero repaints.
[src/ui/primitives/scrollbar/render.rs](../src/ui/primitives/scrollbar/render.rs) therefore schedules a single
one-shot wake for hold expiry and rides the pulse clock only through the
350 ms fade. Driving frames through the hold pinned the pane at pulse rate the
moment any scrollbar became visible.

## Bounding what is visible

- The transcript is virtualized with `list()`; per-commit invalidation is the
  last `STREAM_REMEASURE_TAIL_ROWS` rows only, and row folds, navigation
  turns, response footers, and sidebar rows are all fingerprint-cached
  ([src/app/transcript_view/model.rs](../src/app/transcript_view/model.rs),
  [src/app/sidebar/model.rs](../src/app/sidebar/model.rs)). A fingerprint must hash at
  display granularity: the sidebar row cache keys session recency, and hashing
  raw seconds would bust it on every commit.
- The live reasoning peek renders a **byte window** of the tail
  (`live_reasoning_window_start`,
  [src/app/transcript_view/model.rs](../src/app/transcript_view/model.rs)): markdown cost
  is O(rendered source) per tick regardless of block shape — a wall-of-text
  think is one giant paragraph and a bulleted think one giant list, so a
  block-count cap bounds neither. The slide hysteresis is wide
  (`LIVE_REASONING_WINDOW_MAX`) because fast reasoning appends several KB per
  commit and each slide rebuilds the window from a fresh view. The full trace
  renders once the turn settles.
- `markdown_tail` and block-index element ordinals
  (`block_ix << 16 | position`, [src/md/render.rs](../src/md/render.rs)) let
  a capped walk hand settled blocks the same flatten-cache and veil keys as a
  full walk.
- `MarkdownView::set_text` derives the mended display tail only when content
  or the streaming flag changed — the derivation re-parses the final block and
  runs for every visible row every frame.
- Message rows borrow the session's `Message` and retain one shared raw-source
  snapshot per text revision for copy actions. Selection registration shares
  GPUI's heap text buffer through `Arc<str>` rather than copying it every paint,
  including paragraphs containing math. Selected spans keep that snapshot
  after the row leaves the screen or its content changes.
- The main composer stages pasted text of at least 4,000 Unicode characters
  as `pasted-text.txt`, keeping large pasted documents out of the input and
  transcript layout. Encoding and daemon storage run on the background executor;
  submission waits until storage completes, and the file retains the exact
  clipboard bytes. Ordinary text fields and inline message editors stay inline.

## Attachment and tool images

Daemon-owned images are fetched and decoded on the background executor, with
at most eight concurrent loads. The desktop retains at most 64 cache entries
and 64 MiB of decoded frame bytes, including every frame of animated images.
Failures share the entry limit. Least recently used images are evicted first;
mounted transcript rows stay pinned even when their pane replays a cached
scene. Visible images and an open preview may exceed the budget, then become
evictable when they leave the screen. Removing a session clears the cache;
generation tickets prevent older loads from restoring cleared entries.

Images render directly from `RenderImage`, bypassing GPUI's global encoded
image asset cache. Encoded bytes are discarded after decoding. The last owner
of a decoded image schedules sprite-atlas retirement, including staged and
sent attachment previews.

## Markdown math

Inline `$…$` and display `$$…$$` formulas use the native RaTeX engine
([src/md/math.rs](../src/md/math.rs)). Parsing TeX, loading embedded font
outlines, producing SVGs and rasterizing them all run on the background
executor. A frame only queues cache misses and reads completed results.
The General setting **Render math expressions** is enabled by default.
When disabled, every Markdown surface uses selectable LaTeX text without
queuing math jobs. Right-clicking a rendered formula adds **Copy Expression**
to its context menu; the copied source is captured at the click so later
streaming or layout changes cannot change the expression being copied.

Two workers process batches of up to eight formulas. Pending work is
deduplicated across Markdown views and capped at 128 requests. The image
cache retains at most 256 entries / 32 MiB, including failed results so
invalid formulas never retry on every frame. Eviction explicitly releases
GPUI sprite-atlas entries as well as CPU images. A separate bounded cache
keeps color-independent typesetting for theme and display-scale changes.
Individual formulas are limited to 8 KiB of source and two million raster
pixels; pending, invalid or oversized formulas keep selectable source text.

Ordinary prose retains the existing `StyledText` path. A paragraph containing
math uses one measured element with cached glyph runs and line positions,
including baseline alignment and Unicode wrapping. It does not create an
element per word or start an animation clock. Selection and search use the
original LaTeX byte ranges. The manual measurement is
`cargo test --locked -p michelle --lib md::math::tests::benchmark_native_math_cache -- --ignored --nocapture`.

## Markdown Mermaid

Fenced `mermaid` blocks use native Merman rendering after the response settles
([src/md/render/mermaid.rs](../src/md/render/mermaid.rs)). Parsing, layout, SVG
and font loading, and rasterization run on two background workers, with a
two-second cooperative layout deadline. Frames only queue misses and read an
in-memory cache keyed by source, theme and display scale. Pending work is
deduplicated and capped at 32; completed entries, including failures, are
bounded to 64 entries / 32 MiB. Eviction also retires sprite-atlas images.
Sources are limited to 64 KiB and raster buffers to four million pixels;
long diagrams use a lower raster scale. Pending, invalid or unsupported
diagrams keep selectable code. Find also reveals code for matching blocks.
The manual measurement is
`cargo test --locked -p michelle --lib md::render::mermaid::tests::benchmark_mermaid_cache -- --ignored --nocapture`.

## Measuring

Sampling alone misled this investigation for hours; counters cracked it in one
run. In order of usefulness:

1. **Per-second counters, logged from render.** Static `AtomicU32`s counting
   window frames, per-pane renders, and pump commits, flushed once per second
   to a file from the root render (write on the background executor). One
   streaming run gives the full decomposition — it is how the 40-commits/sec
   reasoning bug and the stuck-stride bug were found after profiles showed
   nothing but generic layout work. Wire it temporarily; do not ship it.
2. **`sample <pid> 5` during a captured stream**, `awk '/Sort by top of
   stack/,0'` for leaves, ancestor-walk for the hot chain. Good for *what*
   is expensive (taffy vs shaping vs app code), useless for *how often*.
   The production binary is stripped — profile the debug build.
3. **CPU traces across a whole turn**: poll `ps -o %cpu= -p <pid>` every
   500 ms from trigger until settle. Averages over a turn hide phase
   plateaus; report both.
4. The built-in FPS counter pins the window at display rate by design and
   cannot measure streaming cadence.

Debug-build numbers overweight taffy/style/scene generics by several fold;
treat them as structure, not as what users feel, and confirm user-facing
claims on a release build.

## Known floor and next levers

With both cadences enforced, a streaming frame still rebuilds every visible
row (gpui `list()` semantics). If that ever needs to shrink: fork-level cached
list rows need a measure-once extension to `ViewElement` caching (cached views
lay out from style, not content, which breaks the list's measurement as-is);
alternatively fold activities into the virtualized list as block-granularity
rows. A smaller lever, in memory and unproven: stable `StyledText` element ids
for gpui's per-element layout memo.
