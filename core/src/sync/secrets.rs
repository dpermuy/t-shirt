/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */


//! What people type to unlock sync: their password, or the recovery code.

use zxcvbn::Score;

use super::Random;

const SHORTEST: usize = 12;

/// How much of a password is judged. The rest can only make it better, and judging takes longer
/// than the length alone would suggest.
const JUDGED: usize = 100;

/// The EFF's long list for passphrases, by the Electronic Frontier Foundation, under the Creative
/// Commons Attribution license (CC BY 3.0 US), without its numbers and a few words that some would rather not get:
/// <https://www.eff.org/dice>.
const WORDS: &str = include_str!("words.txt");

/// The characters of a recovery code, without those that look like others.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LENGTH: usize = 26;

fn words() -> impl Iterator<Item = &'static str> {
    WORDS.lines()
}

/// Why a password is not good enough for sync, if it is not. Whoever has a copy of the server's
/// data can try as many as they like, so this is stricter than for a website.
pub fn password_problem(password: &str, email: &str) -> Option<&'static str> {
    if password.chars().count() < SHORTEST {
        return Some("Use at least 12 characters.");
    }
    let judged: String = password.chars().take(JUDGED).collect();
    let name = email.split('@').next().unwrap_or_default();
    match zxcvbn::zxcvbn(&judged, &[email, name, "t-shirt", "tshirt"]).score() >= Score::Four {
        true => None,
        false => Some("This is easy to guess. Try adding unrelated words."),
    }
}

/// Five random words, which is more than anyone can guess and still possible to remember.
pub fn suggest_password(random: Random) -> String {
    let words: Vec<_> = words().collect();
    let count = words.len() as u16;
    let mut chosen = Vec::new();
    while chosen.len() < 5 {
        let mut bytes = [0; 2];
        random(&mut bytes);
        let number = u16::from_be_bytes(bytes);
        // Past the last multiple, the first words would come up more often.
        if number < u16::MAX / count * count {
            chosen.push(words[usize::from(number % count)]);
        }
    }
    chosen.join(" ")
}

pub fn new_recovery_code(random: Random) -> [u8; 16] {
    let mut code = [0; 16];
    random(&mut code);
    code
}

/// A recovery code as people write it down.
pub fn show_recovery_code(code: &[u8; 16]) -> String {
    let bits = u128::from_be_bytes(*code);
    let mut shown = String::new();
    for index in 0..CODE_LENGTH {
        if index > 0 && index % 5 == 0 && index < 25 {
            shown.push('-');
        }
        // Five bits for each character, and two to spare at the end.
        let digit = match index == CODE_LENGTH - 1 {
            true => bits << 2,
            false => bits >> (123 - 5 * index),
        };
        shown.push(char::from(ALPHABET[(digit & 31) as usize]));
    }
    shown
}

/// Read a recovery code, however its groups and letters were typed.
pub fn read_recovery_code(typed: &str) -> Option<[u8; 16]> {
    let mut digits = Vec::new();
    for char in typed.chars() {
        let char = match char.to_ascii_uppercase() {
            ' ' | '-' | '\n' | '\t' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            char => char,
        };
        let digit = ALPHABET.iter().position(|other| char::from(*other) == char)?;
        digits.push(digit as u128);
    }
    let (last, rest) = digits.split_last()?;
    if digits.len() != CODE_LENGTH || last & 0b11 != 0 {
        return None;
    }
    let bits = rest.iter().fold(0, |bits, digit| bits << 5 | digit);
    Some((bits << 3 | last >> 2).to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMAIL: &str = "ana.lopez@example.com";

    /// Numbers that look random and are the same in every run.
    fn random(seed: u64) -> impl FnMut(&mut [u8]) {
        let mut state = seed;
        move |bytes: &mut [u8]| {
            for byte in bytes {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                *byte = (state >> 56) as u8;
            }
        }
    }

    #[test]
    fn judges_passwords() {
        let short = Some("Use at least 12 characters.");
        let easy = Some("This is easy to guess. Try adding unrelated words.");
        assert_eq!(password_problem("", EMAIL), short);
        assert_eq!(password_problem("short", EMAIL), short);
        // Characters are counted, not bytes.
        assert_eq!(password_problem("üüüüüüüüüüü", EMAIL), short);
        assert_eq!(password_problem("passwordpassword", EMAIL), easy);
        assert_eq!(password_problem("123456789012", EMAIL), easy);
        assert_eq!(password_problem(EMAIL, EMAIL), easy);
        assert_eq!(password_problem("ana.lopez2026", EMAIL), easy);
        for guessable in ["liverpool4ever!", "sunnybeach2026", "correcthorse99", "Tr0ub4dour&3xy"] {
            assert_eq!(password_problem(guessable, EMAIL), easy, "{guessable}");
        }
        assert_eq!(password_problem("plum orbit canyon velvet", EMAIL), None);
    }

    #[test]
    fn judges_long_passwords_quickly() {
        let long = format!("plum orbit canyon velvet {}", "x".repeat(50_000));
        let start = std::time::Instant::now();
        assert_eq!(password_problem(&long, EMAIL), None);
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn suggests_five_words() {
        assert_eq!(words().count(), 7769);
        for seed in 0..1000 {
            let password = suggest_password(&mut random(seed));
            let parts: Vec<_> = password.split(' ').collect();
            assert_eq!(parts.len(), 5, "{password}");
            assert!(parts.iter().all(|part| words().any(|word| word == *part)));
        }
        for seed in 0..20 {
            assert_eq!(password_problem(&suggest_password(&mut random(seed)), EMAIL), None);
        }
    }

    #[test]
    fn skips_numbers_that_would_favor_some_words() {
        // 65,535 is past the last multiple of 7,769 that fits, so it is not used.
        let mut numbers = [0xffff_u16, 0, 1, 2, 3, 4].into_iter();
        let password = suggest_password(&mut |bytes: &mut [u8]| {
            bytes.copy_from_slice(&numbers.next().unwrap().to_be_bytes());
        });
        let first: Vec<_> = words().take(5).collect();
        assert_eq!(password, first.join(" "));
    }

    #[test]
    fn reads_codes_as_people_type_them() {
        for seed in 0..200 {
            let code = new_recovery_code(&mut random(seed));
            let shown = show_recovery_code(&code);
            let groups: Vec<_> = shown.split('-').map(str::len).collect();
            assert_eq!(groups, [5, 5, 5, 5, 6]);
            assert!(!shown.contains(['I', 'L', 'O', 'U']));
            assert_eq!(read_recovery_code(&shown), Some(code));
            let typed = shown.to_lowercase().replace('-', "  ");
            assert_eq!(read_recovery_code(&typed), Some(code));
            let confused = shown
                .replace('0', "o")
                .replacen('1', "I", 1)
                .replace('1', "l");
            assert_eq!(read_recovery_code(&confused), Some(code));
        }
        let shown = show_recovery_code(&[7; 16]);
        assert_eq!(read_recovery_code(&shown[..shown.len() - 1]), None);
        assert_eq!(read_recovery_code(&format!("{shown}0")), None);
        assert_eq!(read_recovery_code(&format!("U{}", &shown[1..])), None);
        assert_eq!(read_recovery_code(""), None);
        // The last character has bits to spare, which are always zero.
        assert_eq!(read_recovery_code(&"Z".repeat(26)), None);
    }
}
