# Fovea Decision Model & Spatial Carousel Contract

> Status: Architecture contract (scoring/ranking rules intentionally deferred to next build).

## 1. Overview & Problem Statement

Fovea must reconcile two competing needs without breaking human spatial muscle memory:

1. **Triage ("What needs me next?")**: An external or heuristic decision model continuously re-evaluates live sessions and ranks which panel deserves user attention next.
2. **Navigation ("Take me back to what I just left")**: When the user jumps directly to a session (e.g., `t1` -> `Alt+G` -> `t4`), `Alt+P` must reliably return to `t1` even if `t1` is currently `working` or a decision model has reordered the queue.

If both triage and recency share a single ordered list that the decision model can scramble, **"Back (`Alt+P`)" and "Next (`Alt+N`)" can collide on the exact same panel** or unexpectedly teleport the user away from their recent trail.

---

## 2. Core Invariant: Disjoint Halves, One Seat per Card

Every live panel exists in **at most one** of three mutually exclusive sets:

| Zone | Shortcut | Owner | Ordering Rule |
| --- | --- | --- | --- |
| **Center (Fovea / Pinned Slots)** | Active focus (`Alt+1..4`, `Alt+[ ]`) | User | Active panel (`focused_addr`) + up to 4 pinned slots (`base_plane_addrs`) |
| **Left Arc (`attention_queue`)** | Pull Next (`Alt+N` / `Alt+→`) | **Decision Model** | Ranked by the decision model (`#1` is closest on the immediate left) |
| **Right Arc (`recency_trail`)** | Step Back (`Alt+P` / `Alt+←`) | **User History Only** | Strict reverse-visit order (`recency_trail[0]` = most recently left panel) |

### Invariant Guarantee
- **Disjoint sets**: `Center ∩ Left ∩ Right = ∅`. No card address ever appears in more than one zone simultaneously.
- **Immutability boundary**: The decision model **only** reorders `attention_queue` (Left) and decides whether to promote an eligible card into `attention_queue`. **It may never reorder `recency_trail` (Right).**
- Consequently, `Alt+N` (`attention_queue[0]`) and `Alt+P` (`recency_trail[0]`) are **mathematically guaranteed to never be the same panel**.

---

## 3. State Watermarks & Promotion (Right -> Left)

Whenever a card `X` leaves Center (via `Alt+N`, `Alt+G`, dock click, etc.):

1. Record a **leave watermark**: `watermark(X) = (left_at, turn, status)`.
2. Push `X` onto the **front** of `recency_trail` (`recency_trail[0] = X`), removing any older occurrence of `X` from `recency_trail` and `attention_queue`.

### While `X` Remains Unchanged
- `X` stays strictly in `recency_trail` (ordered solely by when you left it).
- If `X.status == Working` (or `Done`), it stays visually calm/recessed along the right arc while newer visited cards push behind it—yet **one `Alt+P` immediately recalls it** while it sits at `recency_trail[0]`.
- Because `watermark(X)` matches `(X.turn, X.status)`, the decision model treats `X` as **ineligible** for `attention_queue`.

### Promotion Triggers (Moving `X` from `recency_trail` -> `attention_queue`)
When the decision model detects a meaningful change on `X`:
- **State transition** (e.g., `Working -> Waiting`, finished turn increment, or error/input-needed signal), **or**
- **Re-alert TTL expiry** (optional: `X` remains unhandled in `Waiting` past a configured cooldown, e.g., 10 minutes),

then `X` is **physically removed** from `recency_trail` and inserted into `attention_queue` at the rank assigned by the decision model.

Trace of `t1` -> `Alt+G` to `t4`:
- **Before `t1` finishes**: `t1` sits at `recency_trail[0]` (`Alt+P = t1`), while `attention_queue[0]` (`Alt+N`) is a different panel.
- **Once `t1` flips `Working -> Waiting` and wins attention**: `t1` moves out of `recency_trail` onto `attention_queue[0]`. Now `Alt+N = t1` (urgent front of Left) and `Alt+P = t0` (prior panel on Right). Still strictly disjoint.

---

## 4. Navigation Semantics

| Action | Behavior |
| --- | --- |
| **`Alt+G` / Dock / Click card `Y`** | Current center `C` gets `watermark(C)` and moves to `recency_trail[0]`. `Y` is removed from whichever arc it occupied and enters Center. |
| **`Alt+N` (Pull Next)** | Pops `N = attention_queue[0]` into Center; current `C` gets `watermark(C)` and pushes to `recency_trail[0]`. If `attention_queue` is empty, falls back to cycling cleanly from the oldest entry of `recency_trail`. |
| **`Alt+P` (Step Back)** | Pops `P = recency_trail[0]` into Center; current `C` moves to the front of `attention_queue` (if not dismissed) or holds an explicit forward-redo seat behind `attention_queue` priority items so `Alt+P` -> `Alt+N` behaves naturally like Back/Forward. |

*Open detail for next session*: decide whether `Alt+P` places outgoing `C` strictly at `attention_queue[0]` (pure browser-style Back/Forward priority) or lets urgent `Waiting` arrivals preempt `C`.

---

## 5. Anti-Rug-Pull & Stability Rules

Continuous background reordering by a decision model can break user trust if `attention_queue[0]` changes right as the user hits `Alt+N`. Guardrails:

1. **Top-Slot Hysteresis Margin (`Δ`)**: A challenger `B` only displaces the current `attention_queue[0]` if `score(B) >= score(current_#1) + Δ`, or if `B` experienced a fresh attention-worthy state transition (`Working -> Waiting`).
2. **Active-Stepping Freeze Window**: After any user navigation input (`Alt+N`, `Alt+P`, `Alt+G`, click), freeze `attention_queue[0]` for ~1.5–2.0 seconds so the target shown in the HUD `Next:` pill matches what `Alt+N` pulls.
3. **Unconstrained Tail (`#2..N`)**: Beyond `attention_queue[0]`, the decision model may reorder slots `#2..N` freely on every poll/event tick without disrupting user muscle memory.

---

## 6. Interaction with Pinned Multi-Pane Mode

- Any panel currently pinned in `base_plane_addrs` holds a **Center** seat and is excluded from both `attention_queue` and `recency_trail`.
- **`Alt+1..4` and `Alt+[` / `Alt+]`** switch keyboard focus strictly among pinned Center slots without modifying `attention_queue` or `recency_trail`.
- **`Alt+N` / `Alt+P`** replaces only the **active pinned slot** in place: the outgoing slot panel receives its watermark and enters `recency_trail[0]`, and the incoming panel moves into that same pinned slot index.

---

## 7. Next-Session Backlog

- Define the concrete **decision model rules, inputs, and scoring signals** (attention urgency, idle age, parent/child lineage affinity, turn activity, dismissal cooldown, and Back/Forward preemption policy).
- Add **`Alt+Shift+N` backend/machine picker** (`local` vs. connected Herdr backends such as remote machines from `hc ls`) rather than defaulting solely to `$HOME` locally.
- Address minor **screen-clipping** polish discovered during dogfooding.
- Design the **laptop / narrow-screen fallback** for multi-pane pinned layouts (< ~1400px viewport width).
