//! The nine-key layout.
//!
//! Letters form four alphabetically contiguous runs — one per D-pad
//! direction, so `abc`-style sequences stay predictable. The cut points
//! are searched against the arch-wiki letter frequencies: first few the
//! number of half-filled pages (26 letters never divide into threes, so
//! exactly one run keeps a two-letter tail, the coldest letters), then
//! the expected paging depth. Digits follow the phone keypad
//! (123 / 456 / 789 / 0); punctuation is a curated list in rough usage
//! order.

use crate::freq::LETTER_COUNTS;

pub const PAGE: usize = 3;

pub struct ModeDef {
    pub name: &'static str,
    /// One run per D-pad direction: up, down, left, right.
    pub runs: Vec<Vec<char>>,
}

const PUNCTUATION: [char; 20] = [
    '.', ',', '!', '?', '\'', '"', '-', '_', '/', '@', ':', ';', '(', ')', '&', '%', '$', '#', '*', '=',
];

pub fn modes() -> [ModeDef; 3] {
    [
        ModeDef {
            name: "abc",
            runs: letter_runs(),
        },
        ModeDef {
            name: "123",
            runs: digit_runs(),
        },
        ModeDef {
            name: "symb",
            runs: PUNCTUATION.chunks(5).map(<[char]>::to_vec).collect(),
        },
    ]
}

/// The up direction holds two pages: the first view is one full page and
/// the next three letters are one press away.
const FIRST_PAGES: usize = 2;

fn letter_runs() -> Vec<Vec<char>> {
    let freq: Vec<f64> = ('a'..='z')
        .map(|letter| {
            LETTER_COUNTS
                .iter()
                .find(|(ch, _)| *ch == letter)
                .map(|(_, count)| *count as f64)
                .unwrap_or(0.0)
        })
        .collect();
    let c1 = FIRST_PAGES * PAGE;
    let (c2, c3) = balance_rest_cuts(&freq, c1);
    let letters: Vec<char> = ('a'..='z').collect();
    vec![
        letters[..c1].to_vec(),
        letters[c1..c2].to_vec(),
        letters[c2..c3].to_vec(),
        letters[c3..].to_vec(),
    ]
}

/// Two cuts splitting the rest of the alphabet into three runs, minimising
/// first the number of half-filled pages, then the expected paging depth
/// of the frequencies.
fn balance_rest_cuts(w: &[f64], c1: usize) -> (usize, usize) {
    let mut best: Option<(usize, f64, usize, usize)> = None;
    for c2 in c1 + 1..w.len() - 1 {
        for c3 in c2 + 1..w.len() {
            let (waste, depth) = score(w, c1, c2, c3);
            let better = match best {
                Some((best_waste, best_depth, ..)) => {
                    waste < best_waste || (waste == best_waste && depth < best_depth)
                }
                None => true,
            };
            if better {
                best = Some((waste, depth, c2, c3));
            }
        }
    }
    let best = best.unwrap();
    (best.2, best.3)
}

/// Half-filled pages plus the frequency-weighted page depth of the runs.
fn score(w: &[f64], c1: usize, c2: usize, c3: usize) -> (usize, f64) {
    let mut waste = 0;
    let mut depth = 0.0;
    let mut start = 0;
    for &end in &[c1, c2, c3, w.len()] {
        waste += (PAGE - (end - start) % PAGE) % PAGE;
        for i in start..end {
            depth += w[i] * ((i - start) / PAGE + 1) as f64;
        }
        start = end;
    }
    (waste, depth)
}

fn digit_runs() -> Vec<Vec<char>> {
    // The bottom row carries space and tab beside the zero, phone-style.
    ["123", "456", "789", " 0\t"].map(|run| run.chars().collect()).to_vec()
}

pub fn page_count(run: &[char]) -> usize {
    run.len().div_ceil(PAGE)
}

pub fn page_of(cursor: usize) -> usize {
    cursor / PAGE
}

pub fn page(run: &[char], page: usize) -> &[char] {
    let start = page * PAGE;
    &run[start..(start + PAGE).min(run.len())]
}

/// The default cursor position for a page: its middle letter.
pub fn default_cursor(run: &[char], page_no: usize) -> usize {
    page_no * PAGE + page(run, page_no).len() / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_form_contiguous_runs() {
        let runs = letter_runs();
        let joined: String = runs.concat().into_iter().collect();
        assert_eq!(joined, "abcdefghijklmnopqrstuvwxyz");
        assert!(runs.iter().all(|run| !run.is_empty()));
    }

    #[test]
    fn letters_leave_a_single_cold_tail_page() {
        let runs = letter_runs();
        let runs: Vec<String> = runs.iter().map(|run| run.iter().collect()).collect();
        assert_eq!(runs, ["abcdef", "ghijkl", "mnopq", "rstuvwxyz"]);
        assert_eq!(
            runs.iter().filter(|run| run.len() % PAGE != 0).count(),
            1
        );
    }

    #[test]
    fn pages_are_chunks_of_three() {
        let run: Vec<char> = "abcdefgh".chars().collect();
        assert_eq!(page_count(&run), 3);
        assert_eq!(page(&run, 0), &['a', 'b', 'c']);
        assert_eq!(page(&run, 2), &['g', 'h']);
        assert_eq!(default_cursor(&run, 0), 1);
        assert_eq!(default_cursor(&run, 2), 7);
    }
}
