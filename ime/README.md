# gameshell-ime

Nine-key style text entry for the RG35XX SP (GBA mode).

The handheld has no keyboard; `rg35xxsp-keymap` forwards the built-in
gamepad as plain keys. This daemon consumes those keys, lets the player
type letters, digits and punctuation with the four D-pad keys in the
manner of a phone's nine-key input, shows a small floating box for the
composition, and injects the confirmed text into whatever window holds
keyboard focus through its own uinput virtual keyboard.

## Keys

| key                 | action                                        |
| ------------------- | --------------------------------------------- |
| L1+R1 (Ctrl+Shift)  | toggle the IME on/off                         |
| D-pad               | pick a character run; press again to page it  |
| L2 / R2             | move the selection left/right, crossing pages |
| A                   | confirm the selected character                |
| L1+A                | confirm uppercase                             |
| B                   | cancel the selection; again exits the IME     |
| X                   | backspace                                     |
| Y                   | space                                         |
| SELECT              | cycle abc / 123 / symbols                     |

While the IME is on it grabs the forwarded keyboard device, so the game
sees no joypad input; confirmed text arrives as ordinary key events.

## Layout

Letters form four alphabetically contiguous runs — one per D-pad
direction — so `abc`-style sequences stay predictable:

    up    a b c             page: abc
    down  d e f g h i j k   pages: def | ghi | jk
    left  l m n o p q       pages: lmn | opq
    right r s t u v w x y z pages: rst | uvw | xyz

The cut points are searched against the letter frequency measured in the
arch-wiki text dump: fewest half-filled pages first (26 letters never
divide into threes, so exactly one two-letter tail page remains — the
cold letters j and k), then lowest expected paging depth. Pages hold
three characters and the default cursor sits on the middle one. Digits
follow the phone keypad (123 / 456 / 789 / 0); punctuation is a curated
list in rough usage order.

`scripts/gen_freq.py` regenerates `src/freq.rs` from
`/usr/share/doc/arch-wiki/text/arch-wiki.txt.gz`.

## Build & run

    cargo build --release -p gameshell-ime
    ./target/release/gameshell-ime            # on the device
    ./target/release/gameshell-ime --demo     # scripted UI walkthrough
    ./target/release/gameshell-ime --device NAME

The monospace face is resolved from the system font configuration at
startup (fontique, the same font stack the launcher's slint uses;
override with `GAMESHELL_IME_FONT`) and the ASCII atlas is rasterised
once into memory — no font files are embedded and the build needs no
font package. The floating box is a wlr-layer-shell
surface (niri: bottom centre, no keyboard focus) drawn in software
through `wl_shm`; the whole process stays around 2 MB RSS.

## Run at startup

Add to the niri config:

    spawn-at-startup "gameshell-ime"
