//! `--rights LIST` (PA-44's rights half): 1 to 10 comma-separated names of `desktop::Rights`, which
//! the attach opens the input desktop with. They are held in a fixed-size array, since `Args` is `Copy`.

use jdv_platform_win::desktop::Rights;
use std::fmt;

/// Each name and its right, in `desktop::Rights`' order.
const NAMES: [(&str, Rights); 10] = [
    ("read", Rights::READ_OBJECTS),
    ("create-window", Rights::CREATE_WINDOW),
    ("create-menu", Rights::CREATE_MENU),
    ("hook", Rights::HOOK_CONTROL),
    ("journal-record", Rights::JOURNAL_RECORD),
    ("journal-playback", Rights::JOURNAL_PLAYBACK),
    ("enumerate", Rights::ENUMERATE),
    ("write", Rights::WRITE_OBJECTS),
    ("switch", Rights::SWITCH_DESKTOP),
    ("all", Rights::ALL),
];

/// A parsed LIST, each name's place in [`NAMES`] in order from the first slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RightsList([Option<usize>; NAMES.len()]);

impl RightsList {
    /// Parses LIST, or gives the usage error's message.
    pub fn parse(list: &str) -> Result<RightsList, String> {
        let mut names = [None; NAMES.len()];
        for (n, name) in list.split(',').enumerate() {
            let slot = names.get_mut(n).ok_or("--rights wants 1 to 10 names")?;
            let known = NAMES.iter().position(|&(known, _)| known == name);
            *slot = Some(known.ok_or(format!("--rights has no right {name}"))?);
        }
        Ok(RightsList(names))
    }

    /// The rights the names give together.
    pub fn rights(&self) -> Rights {
        let each = self.0.iter().flatten().map(|&i| NAMES[i].1);
        each.fold(Rights(0), Rights::with)
    }
}

/// LIST as it was given, for the child and the `attach` line.
impl fmt::Display for RightsList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, &i) in self.0.iter().flatten().enumerate() {
            write!(f, "{}{}", if n == 0 { "" } else { "," }, NAMES[i].0)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each name alone gives its right and shows back; together they combine.
    #[test]
    fn each_name_gives_its_right() {
        let each = [
            ("read", 0x0001),
            ("create-window", 0x0002),
            ("create-menu", 0x0004),
            ("hook", 0x0008),
            ("journal-record", 0x0010),
            ("journal-playback", 0x0020),
            ("enumerate", 0x0040),
            ("write", 0x0080),
            ("switch", 0x0100),
            ("all", 0x1000_0000),
        ];
        for (name, bits) in each {
            let list = RightsList::parse(name).unwrap();
            assert_eq!(
                (list.rights(), list.to_string()),
                (Rights(bits), name.to_owned())
            );
        }
        let list = RightsList::parse("read,write,switch").unwrap();
        assert_eq!(list.rights(), Rights(0x0181));
        assert_eq!(list.to_string(), "read,write,switch");
    }

    /// Ten names are the most; eleven, an unknown name and an empty one are refused.
    #[test]
    fn the_bounds_and_each_bad_name() {
        let names = |n: usize| vec!["read"; n].join(",");
        assert_eq!(
            RightsList::parse(&names(10)).unwrap().to_string(),
            names(10)
        );
        for (list, message) in [
            (names(11), "--rights wants 1 to 10 names"),
            (
                "read,readobjects".to_owned(),
                "--rights has no right readobjects",
            ),
            ("READ".to_owned(), "--rights has no right READ"),
            ("read,,write".to_owned(), "--rights has no right "),
            (String::new(), "--rights has no right "),
        ] {
            assert_eq!(RightsList::parse(&list), Err(message.to_owned()), "{list}");
        }
    }
}
