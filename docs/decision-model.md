# Fovea Decision Model & Spatial Carousel Contract

> Status: implemented in `src/attention.rs` (`build_arcs` orders the arcs, `judge_session` reads stop messages).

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

## 3. Queue Rules

A card enters `attention_queue` when its session has stopped. The tiers, most urgent first:

| Tier | Condition |
| --- | --- |
| `Blocked` | The status is `blocked` or `error`. |
| `Overdue` | Any other stopped session that you have not touched for 10 minutes. |
| `Asks` | A finished turn whose stop message asks you for something. |
| `Done` | Any other finished turn. |

- **Order in a tier**: sessions related to the focused card come first (parent, child, or same folder). Then the longest time untouched.
- **Touched** means the later of two times: when the session stopped, and when you last left it.
- **Seen cards stay out.** A card you left enters the queue again when its status or turn changes, or after 10 minutes.
- **The card you left last never returns on time alone**, so `Alt+P` can always go back to it.
- **Children**: a finished turn of a child is left to its parent while the parent is live. A child that is blocked or asks for something enters the queue.
- Working sessions, shells and Chrome tabs never enter the queue.

### What a session asks for

`hc ls` gives only a status. When a session stops, Fovea runs `hc get` once for its stop message and status time. The `decide` model at `FOVEA_DECIDE_URL` then gives the probability that the message needs you. A probability of 0.7 or more sets `Asks`.

The input is the stop message and not the screen. In a test on the live fleet, the last lines of the screen gave worse answers. On 139 messages from the attention-watch log, the message alone gave 88% balanced accuracy. The 0.7 threshold was chosen on the same messages, and their labels came from the watcher session.

If the model does not answer, a message that starts with "Waiting on you" or ends with "?" sets `Asks`.

---

## 4. Navigation Semantics

| Action | Behavior |
| --- | --- |
| **`Alt+G` / Dock / Click card `Y`** | The center card moves to the front of `recency_trail`. `Y` enters Center. The way forward is dropped. |
| **`Alt+N` (Pull Next)** | Takes the first card of `attention_queue`. If the queue is empty, takes the far end of the trail: cards you have not visited, then the oldest. |
| **`Alt+P` (Step Back)** | Takes the front of `recency_trail`. The outgoing card is held at the front of the left arc, so `Alt+N` returns to it. Repeated steps stack. Does nothing when no visited card is on the trail. |

Only a session that blocked after the first `Alt+P` goes ahead of a held card.

---

## 5. Flow Score

The score runs from 0 to 1. Steady input in a Fovea terminal raises it, and it halves every 5 minutes without input (`src/flow.rs`).

- One minute of steady typing gives about 0.6. About four minutes gives 0.8. Continuous typing levels off near 0.87.
- Input counts as time, at 3 characters a second. A held key counts as steady input and no more. A paste counts as 60 seconds at most.
- The session does not matter: typing in three sessions in turn scores the same as typing in one.
- Input in other apps and in the `TRM` bar does not count.

In Flow mode (`Alt+Shift+2`) the score is the urgency that a queued card needs to light up:

| Score | Cards that light up |
| --- | --- |
| Above 0.80 | `Blocked` |
| 0.70 to 0.80 | `Blocked`, `Overdue` |
| 0.40 to 0.70 | `Blocked`, `Overdue`, `Asks` |
| Below 0.40 | All queued cards |

The score changes only the brightness. The order, and what `Alt+N` pulls, stay the same.

---

## 6. Stability

The order changes only when a session changes status, when a card passes 10 minutes, or when you move. Scores do not drift between polls, so there is no hysteresis and no freeze window. Add them if `Alt+N` pulls a card other than the one in the HUD `Next:` pill.

---

## 7. Interaction with Pinned Multi-Pane Mode

- Any panel currently pinned in `base_plane_addrs` holds a **Center** seat and is excluded from both `attention_queue` and `recency_trail`.
- **`Alt+1..4` and `Alt+[` / `Alt+]`** switch keyboard focus strictly among pinned Center slots without modifying `attention_queue` or `recency_trail`.
- **`Alt+N` / `Alt+P`** replaces only the **active pinned slot** in place: the outgoing slot panel enters `recency_trail[0]`, and the incoming panel moves into that same pinned slot index.

---

## 8. Next-Session Backlog

- **`Alt+Shift+N` machine picker**: mostly covered, because a new terminal now opens beside the focused card, on its machine. A picker is needed only to open on a machine with no card in focus.
- Address minor **screen-clipping** polish discovered during dogfooding.
- **Image overlay** (proposed, not committed): a click on an image path or image URL in a terminal opens the image over the center card with GPUI's `img`; Esc closes it. Fetch files from other machines with `hc file read --on`.
- Design the **laptop / narrow-screen fallback** for multi-pane pinned layouts (< ~1400px viewport width).
