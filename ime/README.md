# gameshell-ime

Nine-key style text entry for the RG35XX SP (GBA mode): a Wayland input
method (`zwp_input_method_v2`) for the gamepad that `rg35xxsp-keymap`
remaps into plain keys.

A focused text input makes the IME take the keyboard over, but it stays
transparent: no box, and every key goes back to the application through
its own uinput virtual keyboard (the grab is dropped for the duration of
each write). L1+R1 opens the input state — the floating box shows the
mode and the current page, Y/B/A commit — and L1+R1, START or losing
the text input closes it again, pass-through resuming. Committed text
goes out as `commit_string`; a backspace with nothing of the IME's own
left deletes the application's text. Applications without
`text-input-v3` receive neither the keys nor the text.

## Keys

| key                 | action                                        |
| ------------------- | --------------------------------------------- |
| L1+R1 (Ctrl+Shift)  | open/close the input state                    |
| D-pad               | pick a character run; press again to cycle its pages |
| L2 / R2             | turn the pages of the selected run            |
| Y / B / A           | commit the 1st / 2nd / 3rd character of the page (L1: uppercase) |
| X                   | backspace; forwards to the app when the IME has nothing of its own |
| SELECT              | cycle abc / 123 / symbols (space lives in symbols) |
| START               | close the input state (dedicated off switch)  |

## Layout

Letters form four contiguous runs, one per D-pad direction; the cut
points are balanced against arch-wiki letter frequencies (fewest
half-filled pages first, then shallowest paging). A page holds three
characters, the default cursor sits on the middle one. Digits follow the
phone keypad; space lives in the symbols mode. `scripts/gen_freq.py`
regenerates `src/freq.rs`.

## Build & run

    cargo build --release -p gameshell-ime
    ./target/release/gameshell-ime        # on the device
    ./target/release/gameshell-ime --demo # scripted walkthrough

The box is a `zwp_input_popup_surface_v2` drawn in software through
`wl_shm`. The monospace face is resolved from the system font config at
startup (override with `GAMESHELL_IME_FONT`) and rasterised on first
use; the process idles around 7 MB RSS.

## Run at startup

Add to the niri config:

    spawn-at-startup "gameshell-ime"
