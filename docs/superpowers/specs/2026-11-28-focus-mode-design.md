# Focus mode

Status: approved in chat on 2026-11-28 ("Build it"; settings live in the Tools window).

## Why
Studying gets derailed by habit-opening Discord, games or YouTube. The user wants a focus mode
that keeps chosen apps and websites out of the way while a focus session runs.

## Decisions by the user
- **Blocked apps:** always minimized, never closed. Nothing unsaved is lost.
- **Settings:** a **Focus** page in the Tools window. Choose apps and websites, block or allow.
- **Strictness:** a nudge, not a lock. Stopping the timer ends focus.

## Ideas taken from other blockers
- Block list and allow list modes (Freedom's "Block all except").
- One-click quick sets: Social, Video and Games (Cold Turkey's categories).
- Later, not in v1: an "Open anyway" pause, as in one sec and Opal.

## Behaviour
- **When focus is on:** while a focus timer runs. Paused or stopped focus timers do not block. Focus timers come from:
  - clicking the clock, or its right-click lengths
  - "Start 25 min focus" on a to-do or the greeting
  - the Focus page's Start button

  Plain `/t` timers do not block.
- **Apps:** when a window comes to the front, Buddy checks its process name.
  - In block mode, a listed app is minimized.
  - In allow mode, anything not listed is minimized.

  Buddy, Windows shell parts (Explorer, Start, Search, Task Manager, lock screen, input) and
  WebView2 are never minimized. The pet's clock shakes when Buddy minimizes something.
- **Sites:** Buddy writes `focus.json` (active flag, site list, mode) next to the browser helper's
  folder. The extension asks the native helper for it at start-up and once a minute, then blocks
  those domains with the browser's built-in rules. Blocking stops on its own when focus ends.
  - Allow mode applies to apps only. An allow list for sites would break study research.
  - Site blocking needs the updated extension, reloaded once in the browser.
- **Picking apps:** the Focus page lists apps that currently have windows, plus apps saved
  before, by name and exe. Type to filter, and toggle each one.

## Limits
- Detection runs on window switches through the existing foreground hook, so it adds no polling.
- Rules live in the settings table as JSON: `{mode, apps: [exe], sites: [domain]}`. Exe names
  are lower case, and domains are bare hosts.
- Nothing leaves the machine.
