/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Text without its look, for Paste and Match Style.
//!
//! Some text looks bold, italic or handwritten because its letters are Unicode's mathematical
//! ones, such as 𝐛𝐨𝐥𝐝 or 𝙝𝙚𝙡𝙡𝙤, rather than because of any formatting. Pasting them as plain
//! text keeps them, so they are turned back into the letters and digits they stand for.

/// Turns mathematical letters and digits into ordinary ones. Other text is kept as it is.
pub fn plain_letters(text: &str) -> String {
    text.chars().map(plain_letter).collect()
}

fn plain_letter(character: char) -> char {
    let code = character as u32;
    let found = match code {
        // Thirteen styles of A to Z then a to z, from bold to monospace. Their gaps are filled by
        // the letterlike symbols below, so nothing in them is anything else.
        0x1D400..=0x1D6A3 => letter((code - 0x1D400) % 52),
        0x1D6A4 => Some('ı'),
        0x1D6A5 => Some('ȷ'),
        // Five styles of 0 to 9.
        0x1D7CE..=0x1D7FF => char::from_digit((code - 0x1D7CE) % 10, 10),
        _ => letterlike(character),
    };
    found.unwrap_or(character)
}

/// The letter at an index into A to Z followed by a to z.
fn letter(index: u32) -> Option<char> {
    let start = if index < 26 { b'A' } else { b'a' - 26 };
    char::from_u32(u32::from(start) + index)
}

/// The older symbols that stand in for the mathematical letters Unicode left out.
fn letterlike(character: char) -> Option<char> {
    Some(match character {
        'ℂ' | 'ℭ' => 'C',
        'ℊ' => 'g',
        'ℋ' | 'ℌ' | 'ℍ' => 'H',
        'ℎ' => 'h',
        'ℐ' | 'ℑ' => 'I',
        'ℒ' => 'L',
        'ℕ' => 'N',
        'ℙ' => 'P',
        'ℚ' => 'Q',
        'ℛ' | 'ℜ' | 'ℝ' => 'R',
        'ℤ' | 'ℨ' => 'Z',
        'ℬ' => 'B',
        'ℯ' => 'e',
        'ℰ' => 'E',
        'ℱ' => 'F',
        'ℳ' => 'M',
        'ℴ' => 'o',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_styled_letters_into_plain_ones() {
        assert_eq!(plain_letters("𝙝𝙚𝙡𝙡𝙤 𝙬𝙤𝙧𝙡𝙙"), "hello world");
        assert_eq!(plain_letters("𝐁𝐨𝐥𝐝 𝘐𝘵𝘢𝘭𝘪𝘤 𝓢𝓬𝓻𝓲𝓹𝓽"), "Bold Italic Script");
        assert_eq!(plain_letters("𝔉𝔯𝔞𝔨𝔱𝔲𝔯 𝕯𝖔𝖚𝖇𝖑𝖊 𝚖𝚘𝚗𝚘 𝗭𝘇"), "Fraktur Double mono Zz");
        assert_eq!(plain_letters("𝟏𝟐𝟑 𝟘 𝟿"), "123 0 9");
    }

    #[test]
    fn fills_the_gaps_with_letterlike_symbols() {
        // Unicode left these out of the mathematical letters, as older symbols already had them.
        assert_eq!(plain_letters("𝑃𝑙𝑎𝑛𝑐𝑘 ℎ"), "Planck h");
        assert_eq!(plain_letters("ℝ ℂ ℕ ℤ ℚ ℍ ℙ"), "R C N Z Q H P");
        assert_eq!(plain_letters("ℬℰℱℋℐℒℳℛ ℯℊℴ ℭℌℑℜℨ"), "BEFHILMR ego CHIRZ");
    }

    #[test]
    fn keeps_other_text() {
        let text = "Café, naïve — ｆｕｌｌ 12 ½ ﬁ 😀 日本語 αβγ";
        assert_eq!(plain_letters(text), text);
    }
}
