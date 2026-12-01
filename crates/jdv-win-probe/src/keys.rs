//! `--keys SEQ`: 1 to 16 comma-separated elements, at most 8 of them reads, each
//! `<key>` (a tap: down, then up), `<key>+` (down), `<key>-` (up), `<key>?` (a read) or `alt+<key>` (Alt down, the
//! key tapped, Alt up, as in Alt+Y). They are held in a fixed-size array, since `Args` is
//! `Copy`.

use jdv_platform_win::probe::{Key, Step};
use std::fmt;

/// The most elements, and the most reads among them, so the child's worst case stays within the relay's 48 lines.
const MOST: usize = 16;
const READS: usize = 8;

/// What an element does with its key.
#[rustfmt::skip]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form { Tap, Down, Up, Read, Alt }

/// A parsed SEQ, its elements in order from the first slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys([Option<(Key, Form)>; MOST]);

impl Keys {
    /// Parses SEQ, or gives the usage error's message.
    pub fn parse(seq: &str) -> Result<Keys, String> {
        let mut keys = [None; MOST];
        for (n, element) in seq.split(',').enumerate() {
            let slot = keys.get_mut(n).ok_or("--keys wants 1 to 16 elements")?;
            let (name, form) = match element.as_bytes().last() {
                Some(b'+') => (&element[..element.len() - 1], Form::Down),
                Some(b'-') => (&element[..element.len() - 1], Form::Up),
                Some(b'?') => (&element[..element.len() - 1], Form::Read),
                Some(_) => (element, Form::Tap),
                None => return Err("--keys has an empty element".to_owned()),
            };
            // `alt+<key>`: a tap with Alt held around it; any other name with a `+` in it is no key.
            let (tapped, form) = match name.strip_prefix("alt+") {
                Some(tapped) if form == Form::Tap && tapped != "lalt" => (tapped, Form::Alt),
                _ => (name, form),
            };
            let key = Key::named(tapped).ok_or(format!("--keys has no key {name}"))?;
            *slot = Some((key, form));
        }
        let keys = Keys(keys);
        if keys.reads().count() > READS {
            return Err("--keys wants at most 8 reads".to_owned());
        }
        Ok(keys)
    }

    /// The steps to send, each with its element's place in SEQ from 1; a tap is a `Down` and then an `Up`, and
    /// `alt+<key>`'s is between `lalt`'s `Down` and `Up`, so Alt is always released (the platform sends every step).
    pub fn steps(&self) -> Vec<(usize, Step)> {
        let elements = (1..).zip(self.0.iter().flatten());
        let steps = elements.flat_map(|(i, &(key, form))| match form {
            Form::Tap => vec![(i, Step::Down(key)), (i, Step::Up(key))],
            Form::Down => vec![(i, Step::Down(key))],
            Form::Up => vec![(i, Step::Up(key))],
            Form::Read => vec![(i, Step::Read(key))],
            Form::Alt => vec![
                (i, Step::Down(Key::Lalt)),
                (i, Step::Down(key)),
                (i, Step::Up(key)),
                (i, Step::Up(Key::Lalt)),
            ],
        });
        steps.collect()
    }

    /// The reads, each with its place in SEQ from 1.
    pub fn reads(&self) -> impl Iterator<Item = (usize, Key)> + '_ {
        let elements = (1..).zip(self.0.iter().flatten());
        elements.filter_map(|(i, &(key, form))| (form == Form::Read).then_some((i, key)))
    }
}

/// SEQ as it was given, for the child.
impl fmt::Display for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, &(key, form)) in self.0.iter().flatten().enumerate() {
            let (prefix, suffix) =
                [("", ""), ("", "+"), ("", "-"), ("", "?"), ("alt+", "")][form as usize];
            write!(
                f,
                "{}{prefix}{}{suffix}",
                if n == 0 { "" } else { "," },
                key.name()
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each form, its steps and reads, and SEQ shown back as given.
    #[rustfmt::skip]
    #[test]
    fn each_form_parses_to_its_steps_and_shows_back() {
        let seq = "escape,lshift+,vk-capslock?,lshift-,lwin";
        let keys = Keys::parse(seq).unwrap();
        assert_eq!(keys.to_string(), seq);
        let steps = [(1, Step::Down(Key::Escape)), (1, Step::Up(Key::Escape)), (2, Step::Down(Key::Lshift)),
            (3, Step::Read(Key::VkCapslock)), (4, Step::Up(Key::Lshift)), (5, Step::Down(Key::Lwin)), (5, Step::Up(Key::Lwin))];
        assert_eq!(keys.steps(), steps);
        assert_eq!(keys.reads().collect::<Vec<_>>(), [(3, Key::VkCapslock)]);
    }

    /// 16 elements and 8 reads are the most; 17 elements, 9 reads, an unknown key and an empty element are refused.
    #[rustfmt::skip]
    #[test]
    fn the_bounds_and_each_bad_element() {
        let elements = |n: usize, e: &str| vec![e; n].join(",");
        let reads = format!("{},{}", elements(8, "a?"), elements(8, "tab"));
        assert_eq!(Keys::parse(&reads).unwrap().steps().len(), 24);
        assert_eq!(Keys::parse(&elements(16, "q")).unwrap().steps().len(), 32);
        for (seq, message) in [
            (elements(17, "q"), "--keys wants 1 to 16 elements"), (elements(9, "a?"), "--keys wants at most 8 reads"),
            ("a,numlock".to_owned(), "--keys has no key numlock"), ("a,A".to_owned(), "--keys has no key A"),
            ("a+-".to_owned(), "--keys has no key a+"), ("+".to_owned(), "--keys has no key "),
            ("a,,b".to_owned(), "--keys has an empty element"), ("a,".to_owned(), "--keys has an empty element"),
            (String::new(), "--keys has an empty element"),
            ("alt+".to_owned(), "--keys has no key alt"), ("alt+y+".to_owned(), "--keys has no key alt+y"),
            ("alt+y?".to_owned(), "--keys has no key alt+y"), ("ctrl+y".to_owned(), "--keys has no key ctrl+y"),
            ("alt+alt+y".to_owned(), "--keys has no key alt+alt+y"), ("alt+lalt".to_owned(), "--keys has no key alt+lalt"),
        ] {
            assert_eq!(Keys::parse(&seq), Err(message.to_owned()), "{seq}");
        }
    }

    /// Alt+Y, the consent prompt's "Yes" accelerator: `alt+<key>` is Alt down, the
    /// key tapped, then Alt up, so Alt is always released; it shows back as given, and `lalt` alone is a plain key.
    #[rustfmt::skip]
    #[test]
    fn alt_with_a_key_holds_alt_around_the_tap() {
        let keys = Keys::parse("alt+y").unwrap();
        assert_eq!(keys.to_string(), "alt+y");
        let steps = [(1, Step::Down(Key::Lalt)), (1, Step::Down(Key::Y)), (1, Step::Up(Key::Y)), (1, Step::Up(Key::Lalt))];
        assert_eq!(keys.steps(), steps);
        let keys = Keys::parse("tab,alt+y,lalt-").unwrap();
        assert_eq!(keys.to_string(), "tab,alt+y,lalt-");
        assert_eq!(keys.steps().len(), 7);
        assert_eq!(keys.steps()[6], (3, Step::Up(Key::Lalt)));
        assert_eq!(keys.reads().count(), 0);
    }
}
