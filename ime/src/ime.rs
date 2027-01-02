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
    /// Synthetic code: the on/off toggle, as the control channel sends it
    /// and as the demo script plays it.
    pub const TOGGLE: u16 = 0xffff;
    /// Synthetic code: the demo script asks for the takeover grab.
    pub const ACTIVATE: u16 = 0xfffe;
    pub const L2: u16 = 102; // KEY_HOME       (BTN_TL2)
    pub const UP: u16 = 103;
    pub const LEFT: u16 = 105;
    pub const RIGHT: u16 = 106;
    pub const R2: u16 = 107; // KEY_END        (BTN_TR2)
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
    /// A key that belongs to the application while the IME holds the grab
    /// but processes nothing: the main loop drops the grab, writes the event to
    /// its passthrough device and grabs again.
    Forward(u16, i32),
    Inject(Inject),
    Redraw,
}

#[derive(Debug, PartialEq)]
pub enum State {
    /// No text input focused: no grab, the IME sees nothing.
    Off,
    /// Grabbed, but the IME processes nothing: every key goes straight on
    /// to the application.
    PassThrough,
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
    combo_ready: bool,
    /// Keys forwarded to the application while the gesture forms; they get
    /// a synthetic release when the input state opens.
    held_forward: Vec<u16>,
}

impl Ime {
    pub fn new() -> Self {
        Ime {
            modes: crate::layout::modes(),
            state: State::Off,
            mode: 0,
            buffer: Vec::new(),
            run: None,
            cursor: 0,
            l1_held: false,
            r1_held: false,
            combo_ready: true,
            held_forward: Vec::new(),
        }
    }

    /// The compositor gave a text input focus: take the keyboard over in
    /// the pass-through state until the gesture switches to processing.
    pub fn activate(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if self.state == State::Off {
            self.state = State::PassThrough;
            out.push(Action::Grab);
        }
        out
    }

    /// The compositor deactivated the input method (the text input lost
    /// focus): give the keyboard back entirely.
    pub fn deactivate(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if self.state != State::Off {
            self.state = State::Off;
            self.run = None;
            out.push(Action::Ungrab);
        }
        out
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
            State::Off => {}
            State::PassThrough => self.pass_key(code, value, &mut out),
            State::Processing => self.process_key(code, value, &mut out),
        }
        out
    }

    /// The pass-through state: the grab is held so the L1+R1 gesture is
    /// seen, but the IME processes nothing - every key belongs to the
    /// application.
    fn pass_key(&mut self, code: u16, value: i32, out: &mut Vec<Action>) {
        if value == 1 {
            match code {
                key::L1 => self.l1_held = true,
                key::R1 => self.r1_held = true,
                _ => {}
            }
            if self.combo_ready
                && ((code == key::L1 && self.r1_held) || (code == key::R1 && self.l1_held))
            {
                self.start_processing(out);
                return;
            }
        }
        if value == 0 {
            match code {
                key::L1 => self.l1_held = false,
                key::R1 => self.r1_held = false,
                _ => {}
            }
            self.held_forward.retain(|c| *c != code);
            if !self.l1_held && !self.r1_held {
                self.combo_ready = true;
            }
        }
        if value == 1 && matches!(code, key::L1 | key::R1) {
            self.held_forward.push(code);
        }
        out.push(Action::Forward(code, value));
    }

    /// The processing state: the IME intercepts the keys, edits them and
    /// commits what is confirmed.
    fn process_key(&mut self, code: u16, value: i32, mut out: &mut Vec<Action>) {
        if value == 1 {
            match code {
                key::L1 => self.l1_held = true,
                key::R1 => self.r1_held = true,
                _ => {}
            }
            if self.combo_ready
                && ((code == key::L1 && self.r1_held) || (code == key::R1 && self.l1_held))
            {
                self.stop_processing(out);
                return;
            }
            match code {
                key::UP => self.pick(0, &mut out),
                key::DOWN => self.pick(1, &mut out),
                key::LEFT => self.pick(2, &mut out),
                key::RIGHT => self.pick(3, &mut out),
                key::L2 => self.page_flip(-1, &mut out),
                key::R2 => self.page_flip(1, &mut out),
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
            if !self.l1_held && !self.r1_held {
                self.combo_ready = true;
            }
        }
    }

    fn start_processing(&mut self, out: &mut Vec<Action>) {
        self.state = State::Processing;
        self.run = Some(0);
        self.cursor = crate::layout::default_cursor(&self.modes[self.mode].runs[0], 0);
        self.combo_ready = false;
        out.push(Action::Show);
        // The gesture pressed keys the application was going to get: lift
        // them there with synthetic releases.
        for held in self.held_forward.drain(..) {
            out.push(Action::Forward(held, 0));
        }
    }

    fn stop_processing(&mut self, out: &mut Vec<Action>) {
        self.state = State::PassThrough;
        self.run = None;
        self.combo_ready = true;
        out.push(Action::Hide);
    }

    fn close(&mut self, out: &mut Vec<Action>) {
        if self.state == State::Processing {
            self.stop_processing(out);
        }
    }

    /// Whether the IME is processing input (intercepting keys, showing
    /// the box) as opposed to passing them through.
    pub fn processing(&self) -> bool {
        self.state == State::Processing
    }

    /// The L1+R1 gesture without its forwarding side effects, for the demo
    /// script and the tests.
    pub fn gesture(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        self.l1_held = false;
        self.r1_held = false;
        match self.state {
            State::PassThrough => self.start_processing(&mut out),
            State::Processing => self.stop_processing(&mut out),
            State::Off => {}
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

    /// L2 / R2 turn the pages of the selected run.
    fn page_flip(&mut self, delta: isize, out: &mut Vec<Action>) {
        let Some(dir) = self.run else { return };
        let len = self.modes[self.mode].runs[dir].len() as isize;
        let next = (self.cursor as isize + delta * crate::layout::PAGE as isize).clamp(0, len - 1);
        if next as usize != self.cursor {
            self.cursor = next as usize;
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
        ime.activate();
        ime.gesture();
    }

    #[test]
    fn gesture_switches_the_input_state() {
        let mut ime = Ime::new();
        assert!(!ime.processing());
        ime.activate();
        assert_eq!(ime.gesture(), vec![Action::Show]);
        assert!(ime.processing());
        assert_eq!(ime.gesture(), vec![Action::Hide]);
        assert!(!ime.processing());
    }

    #[test]
    fn pass_through_forwards_keys_and_starts_processing_on_the_gesture() {
        let mut ime = Ime::new();
        ime.activate();
        assert_eq!(ime.key(key::A, 1), vec![Action::Forward(key::A, 1)]);
        assert_eq!(ime.key(key::A, 0), vec![Action::Forward(key::A, 0)]);
        // The gesture keys go to the app while it forms; the completing
        // press opens the input state and lifts them with a release.
        ime.key(key::L1, 1);
        assert_eq!(
            ime.key(key::R1, 1),
            vec![Action::Show, Action::Forward(key::L1, 0)]
        );
        assert!(ime.processing());
    }

    #[test]
    fn start_closes_the_input_state() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(ime.key(key::START, 1), vec![Action::Hide]);
        assert!(!ime.processing());
    }

    #[test]
    fn pick_shows_the_first_page() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(press(&mut ime, key::UP), vec![Action::Redraw]);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['a', 'b', 'c'][..]);
        assert_eq!((page.no, page.total), (1, 1));
    }

    #[test]
    fn l2_and_r2_turn_the_pages() {
        let mut ime = Ime::new();
        on(&mut ime);
        // Run 0 is a single page; run 1 ("defghijk") has three.
        press(&mut ime, key::DOWN);
        press(&mut ime, key::R2);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['g', 'h', 'i'][..]);
        assert_eq!(page.no, 2);
        press(&mut ime, key::L2);
        assert_eq!(ime.view().page.unwrap().no, 1);
        // Clamped at both ends.
        for _ in 0..10 {
            press(&mut ime, key::R2);
        }
        assert_eq!(ime.view().page.unwrap().chars, &['j', 'k'][..]);
        for _ in 0..10 {
            press(&mut ime, key::L2);
        }
        assert_eq!(ime.view().page.unwrap().chars, &['d', 'e', 'f'][..]);
    }

    #[test]
    fn pressing_a_direction_again_cycles_its_pages() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::DOWN); // run 1, first page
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
        // The run stays open; the next page is one R2 away.
        press(&mut ime, key::DOWN);
        press(&mut ime, key::R2);
        press(&mut ime, key::B); // h of [g h i]
        assert_eq!(ime.buffer, &['a', 'b', 'c', 'h'][..]);
    }

    #[test]
    fn l1_held_types_uppercase() {
        let mut ime = Ime::new();
        on(&mut ime);
        ime.key(key::L1, 1);
        press(&mut ime, key::Y);
        assert_eq!(ime.buffer, &['A'][..]);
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
        press(&mut ime, key::RIGHT);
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
        press(&mut ime, key::LEFT);
        assert_eq!(ime.view().page.unwrap().chars, &['7', '8', '9'][..]);
        press(&mut ime, key::SELECT);
        assert_eq!(ime.view().mode, "symb");
        press(&mut ime, key::SELECT);
        assert_eq!(ime.view().mode, "abc");
    }

}
