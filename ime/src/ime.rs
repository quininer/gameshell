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
    pub const L2: u16 = 102; // KEY_HOME       (BTN_TL2)
    pub const UP: u16 = 103;
    pub const LEFT: u16 = 105;
    pub const RIGHT: u16 = 106;
    pub const R2: u16 = 107; // KEY_END        (BTN_TR2)
    pub const DOWN: u16 = 108;
    pub const Y: u16 = 57; // KEY_SPACE      (BTN_NORTH)
}

#[derive(Debug, PartialEq)]
pub enum Inject {
    Char(char),
    Backspace,
    Space,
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

pub struct PageView<'a> {
    pub chars: &'a [char],
    pub selected: usize,
    pub no: usize,
    pub total: usize,
}

pub struct View<'a> {
    pub buffer: &'a [char],
    pub mode: &'a str,
    pub page: Option<PageView<'a>>,
}

pub struct Ime {
    modes: [crate::layout::ModeDef; 3],
    active: bool,
    mode: usize,
    buffer: Vec<char>,
    run: Option<usize>,
    cursor: usize,
    l1_held: bool,
    r1_held: bool,
    combo_ready: bool,
}

impl Ime {
    pub fn new() -> Self {
        Ime {
            modes: crate::layout::modes(),
            active: false,
            mode: 0,
            buffer: Vec::new(),
            run: None,
            cursor: 0,
            l1_held: false,
            r1_held: false,
            combo_ready: true,
        }
    }

    /// The compositor activated the input method (a text input took
    /// focus): switch it on unless it is already on.
    pub fn activate(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if !self.active {
            self.toggle(&mut out);
        }
        out
    }

    /// The compositor deactivated the input method (the text input lost
    /// focus): switch it off unless it is already off.
    pub fn deactivate(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if self.active {
            self.toggle(&mut out);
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
                selected: self.cursor - page * crate::layout::PAGE,
                no: page + 1,
                total: crate::layout::page_count(run),
            }
        });
        View {
            buffer: &self.buffer,
            mode: mode.name,
            page,
        }
    }

    /// Feed one key event (value 0 = release, 1 = press, 2 = repeat).
    pub fn key(&mut self, code: u16, value: i32) -> Vec<Action> {
        let mut out = Vec::new();
        match value {
            0 => {
                match code {
                    key::L1 => self.l1_held = false,
                    key::R1 => self.r1_held = false,
                    _ => return out,
                }
                if !self.l1_held && !self.r1_held {
                    self.combo_ready = true;
                }
                return out;
            }
            1 => {}
            _ => return out,
        }
        match code {
            key::L1 => self.l1_held = true,
            key::R1 => self.r1_held = true,
            _ => {}
        }
        let combo = (code == key::L1 && self.r1_held) || (code == key::R1 && self.l1_held);
        if combo && self.combo_ready {
            self.combo_ready = false;
            self.toggle(&mut out);
            return out;
        }
        if !self.active {
            return out;
        }
        match code {
            key::UP => self.pick(0, &mut out),
            key::DOWN => self.pick(1, &mut out),
            key::LEFT => self.pick(2, &mut out),
            key::RIGHT => self.pick(3, &mut out),
            key::L2 => self.slide(-1, &mut out),
            key::R2 => self.slide(1, &mut out),
            key::A => self.confirm(&mut out),
            key::B => self.cancel(&mut out),
            key::X => self.backspace(&mut out),
            key::Y => self.space(&mut out),
            key::SELECT => self.cycle_mode(&mut out),
            // START is the dedicated off switch: it only ever closes.
            key::START => out.extend(self.deactivate()),
            _ => {}
        }
        out
    }

    fn toggle(&mut self, out: &mut Vec<Action>) {
        self.active = !self.active;
        self.run = None;
        if self.active {
            out.push(Action::Grab);
            out.push(Action::Show);
        } else {
            out.push(Action::Ungrab);
            out.push(Action::Hide);
        }
    }

    fn pick(&mut self, dir: usize, out: &mut Vec<Action>) {
        let run = &self.modes[self.mode].runs[dir];
        let page = if self.run == Some(dir) {
            (crate::layout::page_of(self.cursor) + 1) % crate::layout::page_count(run)
        } else {
            0
        };
        self.run = Some(dir);
        self.cursor = crate::layout::default_cursor(run, page);
        out.push(Action::Redraw);
    }

    fn slide(&mut self, delta: isize, out: &mut Vec<Action>) {
        let Some(dir) = self.run else { return };
        let len = self.modes[self.mode].runs[dir].len();
        let next = (self.cursor as isize + delta).clamp(0, len as isize - 1) as usize;
        if next != self.cursor {
            self.cursor = next;
            out.push(Action::Redraw);
        }
    }

    fn confirm(&mut self, out: &mut Vec<Action>) {
        let Some(dir) = self.run else { return };
        let ch = self.modes[self.mode].runs[dir][self.cursor];
        let ch = if self.l1_held {
            ch.to_ascii_uppercase()
        } else {
            ch
        };
        self.push_char(ch);
        out.push(Action::Inject(Inject::Char(ch)));
        self.run = None;
        out.push(Action::Redraw);
    }

    fn cancel(&mut self, out: &mut Vec<Action>) {
        if self.run.is_some() {
            self.run = None;
            out.push(Action::Redraw);
        } else {
            self.toggle(out);
        }
    }

    fn backspace(&mut self, out: &mut Vec<Action>) {
        if self.buffer.pop().is_some() {
            out.push(Action::Inject(Inject::Backspace));
            out.push(Action::Redraw);
        }
    }

    fn space(&mut self, out: &mut Vec<Action>) {
        self.push_char(' ');
        out.push(Action::Inject(Inject::Space));
        out.push(Action::Redraw);
    }

    fn cycle_mode(&mut self, out: &mut Vec<Action>) {
        self.mode = (self.mode + 1) % self.modes.len();
        self.run = None;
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

    /// Hold L1 and press R1 — the Ctrl+Shift gesture.
    fn on(ime: &mut Ime) {
        ime.key(key::L1, 1);
        ime.key(key::R1, 1);
        ime.key(key::R1, 0);
        ime.key(key::L1, 0);
    }

    #[test]
    fn combo_toggles_the_ime() {
        let mut ime = Ime::new();
        assert!(ime.key(key::L1, 1).is_empty());
        assert_eq!(ime.key(key::R1, 1), vec![Action::Grab, Action::Show]);
        ime.key(key::R1, 0);
        ime.key(key::L1, 0);
        ime.key(key::L1, 1);
        assert_eq!(ime.key(key::R1, 1), vec![Action::Ungrab, Action::Hide]);
        ime.key(key::R1, 0);
        ime.key(key::L1, 0);
    }

    #[test]
    fn start_closes_the_ime() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(ime.key(key::START, 1), vec![Action::Ungrab, Action::Hide]);
        // Once off, START stays quiet.
        assert!(ime.key(key::START, 1).is_empty());
    }

    #[test]
    fn held_combo_does_not_retoggle() {
        let mut ime = Ime::new();
        ime.key(key::L1, 1);
        assert_eq!(ime.key(key::R1, 1), vec![Action::Grab, Action::Show]);
        // R1 still held: auto-repeat and fresh presses must stay quiet.
        assert!(ime.key(key::R1, 2).is_empty());
        assert!(ime.key(key::L1, 0).is_empty());
        assert!(ime.key(key::R1, 0).is_empty());
        // Both released: the combo re-arms and toggles back off.
        assert!(ime.key(key::L1, 1).is_empty());
        assert_eq!(ime.key(key::R1, 1), vec![Action::Ungrab, Action::Hide]);
    }

    #[test]
    fn pick_shows_a_page_with_the_middle_letter_selected() {
        let mut ime = Ime::new();
        on(&mut ime);
        assert_eq!(press(&mut ime, key::UP), vec![Action::Redraw]);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['a', 'b', 'c'][..]);
        assert_eq!(page.selected, 1);
        assert_eq!((page.no, page.total), (1, 1));
    }

    #[test]
    fn same_direction_cycles_pages() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::DOWN);
        press(&mut ime, key::DOWN);
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['g', 'h', 'i'][..]);
        assert_eq!(page.no, 2);
        press(&mut ime, key::DOWN);
        assert_eq!(ime.view().page.unwrap().no, 3);
        press(&mut ime, key::DOWN);
        assert_eq!(ime.view().page.unwrap().no, 1);
    }

    #[test]
    fn sliding_crosses_page_boundaries() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::DOWN); // page [d e f], cursor e
        press(&mut ime, key::R2); // f
        press(&mut ime, key::R2); // g, first letter of page 2
        let page = ime.view().page.unwrap();
        assert_eq!(page.chars, &['g', 'h', 'i'][..]);
        assert_eq!(page.selected, 0);
        press(&mut ime, key::L2);
        assert_eq!(ime.view().page.unwrap().chars, &['d', 'e', 'f'][..]);
        // Clamped at the run edges.
        for _ in 0..10 {
            press(&mut ime, key::L2);
        }
        assert_eq!(ime.view().page.unwrap().selected, 0);
    }

    #[test]
    fn confirm_injects_and_clears_the_selection() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::UP);
        press(&mut ime, key::L2); // cursor on 'a'
        let out = press(&mut ime, key::A);
        assert!(out.contains(&Action::Inject(Inject::Char('a'))));
        assert_eq!(ime.view().buffer, &['a'][..]);
        assert!(ime.view().page.is_none());
    }

    #[test]
    fn l1_held_types_uppercase() {
        let mut ime = Ime::new();
        on(&mut ime);
        ime.key(key::L1, 1);
        press(&mut ime, key::UP);
        press(&mut ime, key::L2);
        let out = press(&mut ime, key::A);
        assert!(out.contains(&Action::Inject(Inject::Char('A'))));
        assert_eq!(ime.view().buffer, &['A'][..]);
    }

    #[test]
    fn b_cancels_the_selection_then_exits() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::UP);
        assert_eq!(press(&mut ime, key::B), vec![Action::Redraw]);
        assert!(ime.view().page.is_none());
        assert_eq!(press(&mut ime, key::B), vec![Action::Ungrab, Action::Hide]);
    }

    #[test]
    fn backspace_and_space() {
        let mut ime = Ime::new();
        on(&mut ime);
        press(&mut ime, key::UP);
        press(&mut ime, key::L2);
        press(&mut ime, key::A); // 'a'
        let out = press(&mut ime, key::X);
        assert!(out.contains(&Action::Inject(Inject::Backspace)));
        assert!(ime.view().buffer.is_empty());
        let out = press(&mut ime, key::Y);
        assert!(out.contains(&Action::Inject(Inject::Space)));
        assert_eq!(ime.view().buffer, &[' '][..]);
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

    #[test]
    fn keys_are_ignored_while_off() {
        let mut ime = Ime::new();
        assert!(ime.key(key::UP, 1).is_empty());
        assert!(ime.key(key::A, 1).is_empty());
        assert!(ime.key(key::SELECT, 1).is_empty());
    }

    #[test]
    fn the_compositor_triggers_the_ime() {
        let mut ime = Ime::new();
        assert_eq!(ime.activate(), vec![Action::Grab, Action::Show]);
        assert!(ime.activate().is_empty());
        assert_eq!(ime.deactivate(), vec![Action::Ungrab, Action::Hide]);
        assert!(ime.deactivate().is_empty());
        // The Ctrl+Shift gesture still toggles while grabbed.
        ime.activate();
        ime.key(key::L1, 1);
        assert_eq!(ime.key(key::R1, 1), vec![Action::Ungrab, Action::Hide]);
    }
}
