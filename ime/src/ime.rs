//! The input method state machine: pure logic, no I/O. The shell in
//! `main.rs` turns the returned actions into input-method-v2 keyboard
//! grabs, committed text and redraws.
//!
//! Input arrives as the KEY_* codes that rg35xxsp-keymap forwards from
//! the built-in gamepad (see `keymap.rs`) and the compositor delivers
//! through the input method keyboard grab: the D-pad becomes the four
//! letter keys, L2/R2 the selector, and Ctrl+Shift (L1+R1) the toggle.

/// The forwarded KEY_* codes, with the physical button in comments.
pub mod key {
    pub const B: u16 = 1; // KEY_ESC        (BTN_SOUTH)
    pub const X: u16 = 14; // KEY_BACKSPACE  (BTN_WEST)
    pub const A: u16 = 28; // KEY_ENTER      (BTN_EAST)
    pub const L1: u16 = 29; // KEY_LEFTCTRL   (BTN_TL)
    pub const R1: u16 = 42; // KEY_LEFTSHIFT  (BTN_TR)
    pub const SELECT: u16 = 59; // KEY_F1         (BTN_SELECT)
    pub const START: u16 = 60; // KEY_F2         (BTN_START)
    /// Synthetic code: the on/off toggle, as the demo script plays it.
    pub const TOGGLE: u16 = 0xffff;
    pub const UP: u16 = 103;
    pub const LEFT: u16 = 105;
    pub const RIGHT: u16 = 106;
    pub const DOWN: u16 = 108;
    pub const Y: u16 = 15; // KEY_TAB        (BTN_NORTH)
}

#[derive(Debug, PartialEq)]
pub enum Inject {
    Char(char),
    Backspace,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Grab,
    Ungrab,
    Show,
    Hide,
    Inject(Inject),
    Redraw,
}

#[derive(Debug, PartialEq)]
pub enum State {
    /// No grab: the application receives the keys directly.
    Idle,
    /// Grabbed and processing: the IME intercepts the keys, edits them and
    /// shows the box.
    Processing,
}

pub struct PageView<'a> {
    pub chars: &'a [char],
    pub no: usize,
    pub total: usize,
}

pub struct View<'a> {
    pub mode: &'a str,
    pub page: Option<PageView<'a>>,
}

pub struct Ime {
    modes: [crate::layout::ModeDef; 3],
    state: State,
    mode: usize,
    buffer: Vec<char>,
    run: Option<usize>,
    cursor: usize,
    l1_held: bool,
    r1_held: bool,
}

impl Ime {
    pub fn new() -> Self {
        Ime {
            modes: crate::layout::modes(),
            state: State::Idle,
            mode: 0,
            buffer: Vec::new(),
            run: None,
            cursor: 0,
            l1_held: false,
            r1_held: false,
        }
    }

    pub fn view(&self) -> View<'_> {
        let mode = &self.modes[self.mode];
        let page = self.run.map(|run| {
            let run = &mode.runs[run];
            let page = crate::layout::page_of(self.cursor);
            PageView {
                chars: crate::layout::page(run, page),
                no: page + 1,
                total: crate::layout::page_count(run),
            }
        });
        View {
            mode: mode.name,
            page,
        }
    }

    /// Feed one key event (value 0 = release, 1 = press, 2 = repeat).
    pub fn key(&mut self, code: u16, value: i32) -> Vec<Action> {
        let mut out = Vec::new();
        match self.state {
            // Without a grab no keys reach the IME at all.
            State::Idle => {}
            State::Processing => self.process_key(code, value, &mut out),
        }
        out
    }

    /// The processing state: the IME intercepts the keys, edits them and
    /// commits what is confirmed.
    fn process_key(&mut self, code: u16, value: i32, mut out: &mut Vec<Action>) {
        if value == 1 {
            if code == key::L1 {
                self.l1_held = true;
                // L1+R1 together is the off gesture.
                if self.r1_held {
                    self.close(&mut out);
                } else {
                    self.page_flip(-1, &mut out);
                }
            }
            if code == key::R1 {
                self.r1_held = true;
                if self.l1_held {
                    self.close(&mut out);
                } else {
                    self.page_flip(1, &mut out);
                }
            }
            match code {
                key::UP => self.pick(0, &mut out),
                key::LEFT => self.pick(1, &mut out),
                key::RIGHT => self.pick(2, &mut out),
                key::DOWN => self.pick(3, &mut out),
                key::Y => self.commit_at(0, &mut out),
                key::B => self.commit_at(1, &mut out),
                key::A => self.commit_at(2, &mut out),
                key::X => self.backspace(&mut out),
                key::SELECT => self.cycle_mode(&mut out),
                // START is the dedicated off switch: it only ever closes.
                key::START => self.close(&mut out),
                _ => {}
            }
        } else if value == 0 {
            match code {
                key::L1 => self.l1_held = false,
                key::R1 => self.r1_held = false,
                _ => {}
            }
        }
    }

    fn start_processing(&mut self, out: &mut Vec<Action>) {
        self.state = State::Processing;
        self.run = Some(0);
        self.cursor = crate::layout::default_cursor(&self.modes[self.mode].runs[0], 0);
        out.push(Action::Grab);
        out.push(Action::Show);
    }

    fn stop_processing(&mut self, out: &mut Vec<Action>) {
        self.state = State::Idle;
        self.run = None;
        out.push(Action::Ungrab);
        out.push(Action::Hide);
    }

    fn close(&mut self, out: &mut Vec<Action>) {
        if self.state == State::Processing {
            self.stop_processing(out);
        }
    }

    /// Whether the IME is processing input (intercepting keys, showing
    /// the box) as opposed to leaving the keys alone.
    pub fn processing(&self) -> bool {
        self.state == State::Processing
    }

    /// Switch the input state: take the keyboard over and show the box, or
    /// give both back. The TOGGLE key and the demo script call this.
    pub fn toggle(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        match self.state {
            State::Idle => self.start_processing(&mut out),
            State::Processing => self.stop_processing(&mut out),
        }
        out
    }

    fn pick(&mut self, dir: usize, out: &mut Vec<Action>) {
        let run = &self.modes[self.mode].runs[dir];
        // Pressing the same direction again cycles its pages.
        let page = if self.run == Some(dir) {
            (crate::layout::page_of(self.cursor) + 1) % crate::layout::page_count(run)
        } else {
            0
        };
        self.run = Some(dir);
        self.cursor = crate::layout::default_cursor(run, page);
        out.push(Action::Redraw);
    }

    /// L1 / R1 turn the pages of the selected run, wrapping around.
    fn page_flip(&mut self, delta: isize, out: &mut Vec<Action>) {
        let Some(dir) = self.run else { return };
        let run = &self.modes[self.mode].runs[dir];
        let pages = crate::layout::page_count(run) as isize;
        let page = (crate::layout::page_of(self.cursor) as isize + delta).rem_euclid(pages);
        let next = page as usize * crate::layout::PAGE + self.cursor % crate::layout::PAGE;
        if next != self.cursor {
            self.cursor = next;
            out.push(Action::Redraw);
        }
    }

    /// Y / B / A commit the first, second or third character of the page.
    fn commit_at(&mut self, at: usize, out: &mut Vec<Action>) {
        let Some(dir) = self.run else { return };
        let run = &self.modes[self.mode].runs[dir];
        let Some(&ch) =
            crate::layout::page(run, crate::layout::page_of(self.cursor)).get(at)
        else {
            return;
        };
        let ch = if self.l1_held {
            ch.to_ascii_uppercase()
        } else {
            ch
        };
        self.push_char(ch);
        out.push(Action::Inject(Inject::Char(ch)));
        out.push(Action::Redraw);
    }

    fn backspace(&mut self, out: &mut Vec<Action>) {
        // Delete our own text first; with nothing left the request still
        // goes out, so the app deletes its own text instead.
        self.buffer.pop();
        out.push(Action::Inject(Inject::Backspace));
        out.push(Action::Redraw);
    }

    fn cycle_mode(&mut self, out: &mut Vec<Action>) {
        self.mode = (self.mode + 1) % self.modes.len();
        self.run = Some(0);
        self.cursor = crate::layout::default_cursor(&self.modes[self.mode].runs[0], 0);
        out.push(Action::Redraw);
    }

    fn push_char(&mut self, ch: char) {
        const CAP: usize = 4096;
        if self.buffer.len() >= CAP {
            self.buffer.remove(0);
        }
        self.buffer.push(ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(ime: &mut Ime, code: u16) -> Vec<Action> {
        let out = ime.key(code, 1);
        ime.key(code, 0);
        out
    }

    /// Start processing input.
    fn on(ime: &mut Ime) {
        ime.toggle();
    }

    #[test]
    fn toggle_switches_the_input_state() {
        let mut ime = Ime::new();
        assert!(!ime.processing());
        assert_eq!(ime.toggle(), vec![Action::Grab, Action::Show]);
        assert!(ime.processing());
        assert_eq!(ime.toggle(), vec![Action::Ungrab, Action::Hide]);
        assert!(!ime.processing());
    }

    #[test]
    fn l1_then_r1_closes_the_input_state() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(ime.key(key::L1, 1), vec![Action::Redraw]); // the second page
        assert_eq!(ime.key(key::R1, 1), vec![Action::Ungrab, Action::Hide]);
        assert!(!ime.processing());
    }

    #[test]
    fn r1_then_l1_closes_the_input_state() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(ime.key(key::R1, 1), vec![Action::Redraw]); // the second page
        assert_eq!(ime.key(key::L1, 1), vec![Action::Ungrab, Action::Hide]);
        assert!(!ime.processing());
    }

    #[test]
    fn start_closes_the_input_state() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(ime.key(key::START, 1), vec![Action::Ungrab, Action::Hide]);
        assert!(!ime.processing());
    }

    #[test]
    fn pick_shows_the_first_page() {
        let mut ime = Ime::new();
        on(&mut ime);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['a', 'b', 'c'][..]);
        assert_eq!((page.no, page.total), (1, 2));
    }

    #[test]
    fn l1_and_r1_turn_the_pages() {
        let mut ime = Ime::new();
        on(&mut ime);
        // Run 1 ("ghijkl") has two pages.
        press(&mut ime, key::LEFT);
        press(&mut ime, key::R1);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['j', 'k', 'l'][..]);
        assert_eq!(page.no, 2);
        press(&mut ime, key::L1);
        assert_eq!(ime.view().page.unwrap().no, 1);
        // Wraps around at both ends.
        for _ in 0..10 {
            press(&mut ime, key::R1);
        }
        assert_eq!(ime.view().page.unwrap().chars, &['g', 'h', 'i'][..]);
        for _ in 0..11 {
            press(&mut ime, key::R1);
        }
        assert_eq!(ime.view().page.unwrap().chars, &['j', 'k', 'l'][..]);
    }

    #[test]
    fn pressing_a_direction_again_cycles_its_pages() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::DOWN); // run 3, first page
        press(&mut ime, key::DOWN);
        assert_eq!(ime.view().page.unwrap().no, 2);
        press(&mut ime, key::DOWN);
        assert_eq!(ime.view().page.unwrap().no, 3);
        // Circular: one press past the last page returns to the first.
        press(&mut ime, key::DOWN);
        assert_eq!(ime.view().page.unwrap().no, 1);
    }

    #[test]
    fn yba_commit_the_page_positions() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::Y); // a
        press(&mut ime, key::B); // b
        press(&mut ime, key::A); // c
        assert_eq!(ime.buffer, &['a', 'b', 'c'][..]);
        // The run stays open; the next page is one R1 away.
        press(&mut ime, key::LEFT);
        press(&mut ime, key::R1);
        press(&mut ime, key::B); // k of [j k l]
        assert_eq!(ime.buffer, &['a', 'b', 'c', 'k'][..]);
    }

    #[test]
    fn l1_held_types_uppercase() {
        let mut ime = Ime::new();
        on(&mut ime);
        ime.key(key::L1, 1); // turns to the second page and holds shift
        press(&mut ime, key::Y);
        assert_eq!(ime.buffer, &['D'][..]);
    }

    #[test]
    fn x_deletes_our_text_then_forwards() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::Y); // a
        let out = press(&mut ime, key::X);
        assert!(out.contains(&Action::Inject(Inject::Backspace)));
        assert!(ime.buffer.is_empty());
        // Nothing of ours left: the request still goes out, so the app
        // deletes its own text.
        let out = press(&mut ime, key::X);
        assert!(out.contains(&Action::Inject(Inject::Backspace)));
    }

    #[test]
    fn digits_bottom_row_holds_space_zero_tab() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::SELECT); // 123
        press(&mut ime, key::DOWN);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &[' ', '0', '\t'][..]);
        press(&mut ime, key::Y);
        press(&mut ime, key::B);
        assert_eq!(ime.buffer, &[' ', '0'][..]);
    }

    #[test]
    fn select_cycles_the_modes() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(ime.view().mode, "abc");
        press(&mut ime, key::SELECT);
        assert_eq!(ime.view().mode, "123");
        press(&mut ime, key::RIGHT);
        assert_eq!(ime.view().page.unwrap().chars, &['7', '8', '9'][..]);
        press(&mut ime, key::SELECT);
        assert_eq!(ime.view().mode, "symb");
        press(&mut ime, key::SELECT);
        assert_eq!(ime.view().mode, "abc");
    }

}
