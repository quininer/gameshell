# gameshell-ime

Nine-key style text entry for the RG35XX SP (GBA mode).

The handheld has no keyboard; `rg35xxsp-keymap` forwards the built-in
gamepad as plain keys. This daemon is a Wayland input method
(`zwp_input_method_v2`): when a text input takes focus the compositor
activates it, the forwarded keys arrive through the input method
keyboard grab, the player types letters, digits and punctuation with
the four D-pad keys in the manner of a phone's nine-key input, a small
floating box shows the composition, and the confirmed text is committed
to the focused text input.

## Keys

| key                 | action                                        |
| ------------------- | --------------------------------------------- |
| L1+R1 (Ctrl+Shift)  | toggle the IME on/off while it is on          |
| D-pad               | pick a character run; press again to page it  |
| L2 / R2             | move the selection left/right, crossing pages |
| A                   | confirm the selected character                |
| L1+A                | confirm uppercase                             |
| B                   | cancel the selection; again exits the IME     |
| X                   | backspace                                     |
| Y                   | space                                         |
| SELECT              | cycle abc / 123 / symbols                     |
| START               | close the IME (dedicated off switch)          |

The IME switches on when the compositor activates it (a text input
gains focus) and off when the text input goes away; L1+R1 and a second
B, and START also switch it off. While it is on it holds the input method keyboard
grab, so the focused application sees no joypad input; confirmed text
is committed to the focused text input (`commit_string` /
`delete_surrounding_text`). Applications without a text input
(`text-input-v3`) therefore receive neither the keys nor the text.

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

The monospace face is resolved from the system font configuration at
startup (fontique, the same font stack the launcher's slint uses;
override with `GAMESHELL_IME_FONT`); fontique maps the font file
read-only and the font borrows that mapping — no private copy of a
multi-megabyte face — while glyphs are rasterised on first use and
cached, so only the characters actually drawn occupy memory. No font
files are embedded and the build needs no font package. The floating
box is a `zwp_input_popup_surface_v2`: the compositor places it at the
text input and reveals it exactly while the input method is active, so
it follows the input and disappears on its own when the input loses
focus. It is drawn in software through `wl_shm`; the whole process stays
around 7 MB RSS (measured
idle on the dev machine, of which ~3 MB is shared library pages; the
private set is ~3.4 MB Pss).

## Run at startup

Add to the niri config:

    spawn-at-startup "gameshell-ime"
