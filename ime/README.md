# gameshell-ime

Nine-key style text entry for the RG35XX SP: a Wayland input method
(`zwp_input_method_v2`) for the gamepad that `rg35xxsp-keymap` remaps
into plain keys.

It follows the focused text input: nothing focused, no grab. Focused, it
takes the keyboard over in the *pass-through* state — keys go straight
on to the application, no box — and L1+R1 switches to the *processing*
state, where it intercepts the keys, shows a floating box and commits
with Y/B/A (X backspaces). L1+R1 or START returns to pass-through;
losing the text input releases the grab.

## Keys

| key                 | action                                        |
| ------------------- | --------------------------------------------- |
| L1+R1 (Ctrl+Shift)  | toggle pass-through / processing              |
| D-pad               | pick a character run; press again to cycle its pages |
| L2 / R2             | turn the pages of the selected run            |
| Y / B / A           | commit the 1st / 2nd / 3rd character of the page (L1: uppercase) |
| X                   | backspace; forwards to the app when the IME has nothing of its own |
| SELECT              | cycle abc / 123 / symbols (space and tab: digits' bottom row) |
| START               | back to pass-through                          |

## Layout

Letters form four contiguous runs, one per D-pad direction, cut points
balanced against arch-wiki letter frequencies; pages hold three
characters. Digits follow the phone keypad and the bottom row carries
space, 0 and tab. `scripts/gen_freq.py` regenerates `src/freq.rs`.

## Build & run

    cargo build --release -p gameshell-ime
    ./target/release/gameshell-ime        # on the device
    ./target/release/gameshell-ime --demo # scripted walkthrough

## Run at startup

niri config: `spawn-at-startup "gameshell-ime"`
