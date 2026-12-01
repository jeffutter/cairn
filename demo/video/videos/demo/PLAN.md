# Plan: Cairn demo

## Purpose
- Audience: developers who work with coding agents and may adopt cairn.
- Takeaway: an agent asks for a review, a person comments, the agent revises. It works in Claude Code, a browser, a shell and Herdr.
- Constraints / hard guidelines:
  - A single video of about two minutes.
  - No voiceover. The on-screen headlines have to explain everything.
  - No explanatory comments typed inside terminals.
  - Terminals and pages sit in windows on a desktop.

## Style
- Active style: signature (the scree demo's: navy desktop, gold and cyan)

## Audio intent
- Voiceover: no
- Sound effects: no
- Background music: no
- Notes: silent. Leave each result on screen long enough to read.

## Segment outline
| Segment | Headlines |
|---|---|
| title | Cairn |
| claude | Ask your agent. It already knows cairn. / It submits the work and waits for you |
| review | Read it in your browser / Comment on the exact line / Or on a whole section |
| claude-reply | Your agent reads and revises |
| resolve | You decide when it is done |
| kinds | More than markdown |
| cli-split | You get text. Agents get JSON. |
| cli-work | The whole loop from a shell |
| herdr | Built into Herdr / It opens when your agent submits / Comment without leaving the terminal / Replies arrive in the panel |
| close | One binary. One SQLite file. |

## Capturing
See [`demo/README.md`](../../../README.md).

---

## Log

### 2026-12-01 - Full cut
- Ten segments, capture pipeline and style carried over from the scree demo.
- Added browser screenshot scenes (`web.py`, `components/shots.ts`), which the Herdr scene shares.
