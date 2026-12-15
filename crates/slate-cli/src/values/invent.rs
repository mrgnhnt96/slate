//! Made-up data for `uuid` and `random email`, `name`, `text`, `digits`:
//! every pick comes from the test's seeded numbers, so `--seed` plays the
//! same ones again. `below(n)` gives 0 up to `n`, not `n`.

const FIRST: &[&str] = &[
    "Ada", "Ben", "Cleo", "Dev", "Eli", "Fay", "Gus", "Hana", "Ivo", "Jun", "Kai", "Lena", "Milo", "Nia", "Omar",
    "Pia", "Quinn", "Rosa", "Sam", "Tess", "Uma", "Vic", "Wren", "Yara", "Zed",
];

const LAST: &[&str] = &[
    "Adams", "Bell", "Chen", "Diaz", "Evans", "Fox", "Garcia", "Hill", "Ito", "Jones", "Khan", "Lopez", "Moore",
    "Nash", "Okafor", "Patel", "Reyes", "Smith", "Tran", "Usher", "Vega", "Wong", "Young", "Zhou",
];

const WORDS: &[&str] = &[
    "amber", "brisk", "candle", "dune", "ember", "fable", "grove", "harbor", "iris", "juniper", "kettle", "lantern",
    "meadow", "nectar", "orchid", "pebble", "quartz", "river", "sable", "tundra", "umber", "violet", "willow",
    "yonder", "zephyr",
];

fn pick<'a>(list: &[&'a str], below: &mut dyn FnMut(u64) -> u64) -> &'a str {
    list[below(list.len() as u64) as usize]
}

pub fn name(below: &mut dyn FnMut(u64) -> u64) -> String {
    format!("{} {}", pick(FIRST, below), pick(LAST, below))
}

/// `ada.chen482@example.com`: the number keeps two picks apart.
pub fn email(below: &mut dyn FnMut(u64) -> u64) -> String {
    let (first, last) = (pick(FIRST, below).to_lowercase(), pick(LAST, below).to_lowercase());
    format!("{first}.{last}{}@example.com", below(1000))
}

/// Exactly `length` characters of words and spaces, ending in a letter.
pub fn text(length: usize, below: &mut dyn FnMut(u64) -> u64) -> String {
    let mut out = String::new();
    while out.chars().count() < length {
        if !out.is_empty() {
            out.push(' ');
        }
        out += pick(WORDS, below);
    }
    let mut out: Vec<char> = out.chars().take(length).collect();
    if out.last() == Some(&' ') {
        let letter = (b'a' + below(26) as u8) as char;
        *out.last_mut().expect("it has a last") = letter;
    }
    out.into_iter().collect()
}

pub fn digits(length: usize, below: &mut dyn FnMut(u64) -> u64) -> String {
    (0..length).map(|_| char::from(b'0' + below(10) as u8)).collect()
}

/// A version 4 id from two 64-bit picks.
pub fn uuid(high: u64, low: u64) -> String {
    let high = (high & !0xf000) | 0x4000;
    let low = (low & !(0b11 << 62)) | (0b10 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0xffff,
        low >> 48,
        low & 0xffff_ffff_ffff
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counting() -> impl FnMut(u64) -> u64 {
        let mut at = 0;
        move |count| {
            at += 7;
            at % count
        }
    }

    #[test]
    fn text_is_the_length_asked_and_ends_in_a_letter() {
        for length in 1..60 {
            let made = text(length, &mut counting());
            assert_eq!(made.chars().count(), length);
            assert!(made.ends_with(|c: char| c.is_ascii_lowercase()), "{made:?}");
        }
    }

    #[test]
    fn email_name_and_digits_have_their_shape() {
        let email = email(&mut counting());
        assert!(email.ends_with("@example.com") && email.is_ascii(), "{email}");
        assert_eq!(name(&mut counting()).split(' ').count(), 2);
        let digits = digits(6, &mut counting());
        assert!(digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn a_uuid_says_version_4_and_its_variant() {
        let id = uuid(u64::MAX, u64::MAX);
        let parts: Vec<_> = id.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4'));
        assert!(parts[3].starts_with('b'), "{id}");
    }
}
