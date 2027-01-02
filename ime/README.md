# gameshell-ime

Nine-key style text entry for the RG35XX SP: a Wayland input method
(`zwp_input_method_v2`) for the gamepad that `rg35xxsp-keymap` remaps
into plain keys.

It holds no grab until the input state opens, so the application always
receives the keys directly. L1+R1 — rg35xxsp-keymap sees it, reading the
joypad without grabbing — runs `gameshell-ime active`, which connects to
the IME's unix socket under XDG_RUNTIME_DIR and toggles the input state:
the IME takes the keyboard over (grab) and shows the box, and the same
gesture or START hands it back. The event loop is one poll over the
wayland socket and the IME's listening socket; there are no periodic
wakeups.

## Keys

| key                 | action                                        |
| ------------------- | --------------------------------------------- |
| L1+R1 (Ctrl+Shift)  | switch the input state (open and close)      |
| D-pad               | pick a character run; press again to cycle its pages |
| L1 / R1 (single)    | turn the pages of the selected run, wrapping |
| Y / B / A           | commit the 1st / 2nd / 3rd character of the page (L1: uppercase) |
| X                   | backspace; forwards to the app when the IME has nothing of its own |
| SELECT              | cycle abc / 123 / symbols (space and tab: digits' bottom row) |
| START               | back to pass-through                          |

## Layout

Letters form four contiguous runs, one per D-pad direction, cut points
balanced against arch-wiki letter frequencies; pages hold three
characters. The up run holds two pages so the first view and the next
three letters stay one press apart. Digits follow the phone keypad and
the bottom row carries space, 0 and tab. `scripts/gen_freq.py`
regenerates `src/freq.rs`.

## Build & run

    cargo build --release -p gameshell-ime
    ./target/release/gameshell-ime        # on the device
    ./target/release/gameshell-ime --demo # scripted walkthrough

## Run at startup

niri config: `spawn-at-startup "gameshell-ime"`
