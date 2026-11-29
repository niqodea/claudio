//! The class of each character, as vim's word motions take it: a word is a run of characters
//! of one class, so a word ends where the class changes, like between kanji and kana, or
//! between an emoji and the punctuation after it. This ports vim's `utf_class_buf` and its
//! tables as vim has them, with Unix's default 'iskeyword', `@,48-57,_,192-255`.
//! Ref: <https://github.com/vim/vim/blob/v9.1.1780/src/mbyte.c>, `utf_class_buf` and `emoji_all`
//! Ref: <https://vimhelp.org/options.txt.html#%27iskeyword%27>

/// The Vim version whose tables this ports. An older Vim has other tables, so it gives some
/// characters other classes.
#[cfg(test)]
pub const VIM_PATCH: &str = "9.1.1780";

/// The class of a character, in vim's terms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Class {
    Blank,
    Punctuation,
    Word,
    Emoji,
    Superscript,
    Subscript,
    Braille,
    Hiragana,
    Katakana,
    /// CJK ideographs, like kanji and hanzi.
    Ideograph,
    Hangul,
}

/// The class of `character`, as vim's `utf_class_buf` gives it. A line break is blank, as the
/// end of a line is to vim.
pub fn class(character: char) -> Class {
    let code = u32::from(character);
    if code < 0x100 {
        return match character {
            ' ' | '\t' | '\n' | '\0' | '\u{a0}' => Class::Blank,
            _ if is_keyword(character) => Class::Word,
            _ => Class::Punctuation,
        };
    }
    find(&EMOJI, code)
        .or_else(|| find(&CLASSES, code))
        .unwrap_or(Class::Word)
}

/// Whether `character`, below U+0100, is in Unix's default 'iskeyword', `@,48-57,_,192-255`,
/// where `@` takes the characters vim finds lower or upper case: of those not in the ranges, the
/// ASCII letters and `µ`, whose upper case is `Μ`.
fn is_keyword(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | 'µ' | '\u{c0}'..='\u{ff}')
}

/// The class of the interval of `table` that holds `code`, where `table` holds sorted intervals
/// that do not overlap.
fn find(table: &[(u32, u32, Class)], code: u32) -> Option<Class> {
    let index = table.partition_point(|&(_, last, _)| last < code);
    let &(first, _, class) = table.get(index)?;
    (first <= code).then_some(class)
}

/// vim's `classes`: the characters from U+0100 whose class is not a word's, as sorted intervals
/// that do not overlap.
const CLASSES: [(u32, u32, Class); 71] = [
    (0x037e, 0x037e, Class::Punctuation), // Greek question mark
    (0x0387, 0x0387, Class::Punctuation), // Greek ano teleia
    (0x055a, 0x055f, Class::Punctuation), // Armenian punctuation
    (0x0589, 0x0589, Class::Punctuation), // Armenian full stop
    (0x05be, 0x05be, Class::Punctuation),
    (0x05c0, 0x05c0, Class::Punctuation),
    (0x05c3, 0x05c3, Class::Punctuation),
    (0x05f3, 0x05f4, Class::Punctuation),
    (0x060c, 0x060c, Class::Punctuation),
    (0x061b, 0x061b, Class::Punctuation),
    (0x061f, 0x061f, Class::Punctuation),
    (0x066a, 0x066d, Class::Punctuation),
    (0x06d4, 0x06d4, Class::Punctuation),
    (0x0700, 0x070d, Class::Punctuation), // Syriac punctuation
    (0x0964, 0x0965, Class::Punctuation),
    (0x0970, 0x0970, Class::Punctuation),
    (0x0df4, 0x0df4, Class::Punctuation),
    (0x0e4f, 0x0e4f, Class::Punctuation),
    (0x0e5a, 0x0e5b, Class::Punctuation),
    (0x0f04, 0x0f12, Class::Punctuation),
    (0x0f3a, 0x0f3d, Class::Punctuation),
    (0x0f85, 0x0f85, Class::Punctuation),
    (0x104a, 0x104f, Class::Punctuation), // Myanmar punctuation
    (0x10fb, 0x10fb, Class::Punctuation), // Georgian punctuation
    (0x1361, 0x1368, Class::Punctuation), // Ethiopic punctuation
    (0x166d, 0x166e, Class::Punctuation), // Canadian Syl. punctuation
    (0x1680, 0x1680, Class::Blank),
    (0x169b, 0x169c, Class::Punctuation),
    (0x16eb, 0x16ed, Class::Punctuation),
    (0x1735, 0x1736, Class::Punctuation),
    (0x17d4, 0x17dc, Class::Punctuation), // Khmer punctuation
    (0x1800, 0x180a, Class::Punctuation), // Mongolian punctuation
    (0x2000, 0x200b, Class::Blank),       // spaces
    (0x200c, 0x2027, Class::Punctuation), // punctuation and symbols
    (0x2028, 0x2029, Class::Blank),
    (0x202a, 0x202e, Class::Punctuation), // punctuation and symbols
    (0x202f, 0x202f, Class::Blank),
    (0x2030, 0x205e, Class::Punctuation), // punctuation and symbols
    (0x205f, 0x205f, Class::Blank),
    (0x2060, 0x206f, Class::Punctuation), // punctuation and symbols
    (0x2070, 0x207f, Class::Superscript), // superscript
    (0x2080, 0x2094, Class::Subscript),   // subscript
    (0x20a0, 0x27ff, Class::Punctuation), // all kinds of symbols
    (0x2800, 0x28ff, Class::Braille),     // braille
    (0x2900, 0x2998, Class::Punctuation), // arrows, brackets, etc.
    (0x29d8, 0x29db, Class::Punctuation),
    (0x29fc, 0x29fd, Class::Punctuation),
    (0x2e00, 0x2e7f, Class::Punctuation), // supplemental punctuation
    (0x3000, 0x3000, Class::Blank),       // ideographic space
    (0x3001, 0x3020, Class::Punctuation), // ideographic punctuation
    (0x3030, 0x3030, Class::Punctuation),
    (0x303d, 0x303d, Class::Punctuation),
    (0x3040, 0x309f, Class::Hiragana),  // Hiragana
    (0x30a0, 0x30ff, Class::Katakana),  // Katakana
    (0x3300, 0x9fff, Class::Ideograph), // CJK Ideographs
    (0xac00, 0xd7a3, Class::Hangul),    // Hangul Syllables
    (0xf900, 0xfaff, Class::Ideograph), // CJK Ideographs
    (0xfd3e, 0xfd3f, Class::Punctuation),
    (0xfe30, 0xfe6b, Class::Punctuation),   // punctuation forms
    (0xff00, 0xff0f, Class::Punctuation),   // half/fullwidth ASCII
    (0xff1a, 0xff20, Class::Punctuation),   // half/fullwidth ASCII
    (0xff3b, 0xff40, Class::Punctuation),   // half/fullwidth ASCII
    (0xff5b, 0xff65, Class::Punctuation),   // half/fullwidth ASCII
    (0x1d000, 0x1d24f, Class::Punctuation), // Musical notation
    (0x1d400, 0x1d7ff, Class::Punctuation), // Mathematical Alphanumeric Symbols
    (0x1f000, 0x1f2ff, Class::Punctuation), // Game pieces; enclosed characters
    (0x1f300, 0x1f9ff, Class::Punctuation), // Many symbol blocks
    (0x20000, 0x2a6df, Class::Ideograph),   // CJK Ideographs
    (0x2a700, 0x2b73f, Class::Ideograph),   // CJK Ideographs
    (0x2b740, 0x2b81f, Class::Ideograph),   // CJK Ideographs
    (0x2f800, 0x2fa1f, Class::Ideograph),   // CJK Ideographs
];

/// vim's `emoji_all`: the emoji, as sorted intervals that do not overlap.
const EMOJI: [(u32, u32, Class); 146] = [
    (0x203c, 0x203c, Class::Emoji),
    (0x2049, 0x2049, Class::Emoji),
    (0x2122, 0x2122, Class::Emoji),
    (0x2139, 0x2139, Class::Emoji),
    (0x2194, 0x2199, Class::Emoji),
    (0x21a9, 0x21aa, Class::Emoji),
    (0x231a, 0x231b, Class::Emoji),
    (0x2328, 0x2328, Class::Emoji),
    (0x23cf, 0x23cf, Class::Emoji),
    (0x23e9, 0x23f3, Class::Emoji),
    (0x23f8, 0x23fa, Class::Emoji),
    (0x24c2, 0x24c2, Class::Emoji),
    (0x25aa, 0x25ab, Class::Emoji),
    (0x25b6, 0x25b6, Class::Emoji),
    (0x25c0, 0x25c0, Class::Emoji),
    (0x25fb, 0x25fe, Class::Emoji),
    (0x2600, 0x2604, Class::Emoji),
    (0x260e, 0x260e, Class::Emoji),
    (0x2611, 0x2611, Class::Emoji),
    (0x2614, 0x2615, Class::Emoji),
    (0x2618, 0x2618, Class::Emoji),
    (0x261d, 0x261d, Class::Emoji),
    (0x2620, 0x2620, Class::Emoji),
    (0x2622, 0x2623, Class::Emoji),
    (0x2626, 0x2626, Class::Emoji),
    (0x262a, 0x262a, Class::Emoji),
    (0x262e, 0x262f, Class::Emoji),
    (0x2638, 0x263a, Class::Emoji),
    (0x2640, 0x2640, Class::Emoji),
    (0x2642, 0x2642, Class::Emoji),
    (0x2648, 0x2653, Class::Emoji),
    (0x265f, 0x2660, Class::Emoji),
    (0x2663, 0x2663, Class::Emoji),
    (0x2665, 0x2666, Class::Emoji),
    (0x2668, 0x2668, Class::Emoji),
    (0x267b, 0x267b, Class::Emoji),
    (0x267e, 0x267f, Class::Emoji),
    (0x2692, 0x2697, Class::Emoji),
    (0x2699, 0x2699, Class::Emoji),
    (0x269b, 0x269c, Class::Emoji),
    (0x26a0, 0x26a1, Class::Emoji),
    (0x26a7, 0x26a7, Class::Emoji),
    (0x26aa, 0x26ab, Class::Emoji),
    (0x26b0, 0x26b1, Class::Emoji),
    (0x26bd, 0x26be, Class::Emoji),
    (0x26c4, 0x26c5, Class::Emoji),
    (0x26c8, 0x26c8, Class::Emoji),
    (0x26ce, 0x26cf, Class::Emoji),
    (0x26d1, 0x26d1, Class::Emoji),
    (0x26d3, 0x26d4, Class::Emoji),
    (0x26e9, 0x26ea, Class::Emoji),
    (0x26f0, 0x26f5, Class::Emoji),
    (0x26f7, 0x26fa, Class::Emoji),
    (0x26fd, 0x26fd, Class::Emoji),
    (0x2702, 0x2702, Class::Emoji),
    (0x2705, 0x2705, Class::Emoji),
    (0x2708, 0x270d, Class::Emoji),
    (0x270f, 0x270f, Class::Emoji),
    (0x2712, 0x2712, Class::Emoji),
    (0x2714, 0x2714, Class::Emoji),
    (0x2716, 0x2716, Class::Emoji),
    (0x271d, 0x271d, Class::Emoji),
    (0x2721, 0x2721, Class::Emoji),
    (0x2728, 0x2728, Class::Emoji),
    (0x2733, 0x2734, Class::Emoji),
    (0x2744, 0x2744, Class::Emoji),
    (0x2747, 0x2747, Class::Emoji),
    (0x274c, 0x274c, Class::Emoji),
    (0x274e, 0x274e, Class::Emoji),
    (0x2753, 0x2755, Class::Emoji),
    (0x2757, 0x2757, Class::Emoji),
    (0x2763, 0x2764, Class::Emoji),
    (0x2795, 0x2797, Class::Emoji),
    (0x27a1, 0x27a1, Class::Emoji),
    (0x27b0, 0x27b0, Class::Emoji),
    (0x27bf, 0x27bf, Class::Emoji),
    (0x2934, 0x2935, Class::Emoji),
    (0x2b05, 0x2b07, Class::Emoji),
    (0x2b1b, 0x2b1c, Class::Emoji),
    (0x2b50, 0x2b50, Class::Emoji),
    (0x2b55, 0x2b55, Class::Emoji),
    (0x3030, 0x3030, Class::Emoji),
    (0x303d, 0x303d, Class::Emoji),
    (0x3297, 0x3297, Class::Emoji),
    (0x3299, 0x3299, Class::Emoji),
    (0x1f004, 0x1f004, Class::Emoji),
    (0x1f0cf, 0x1f0cf, Class::Emoji),
    (0x1f170, 0x1f171, Class::Emoji),
    (0x1f17e, 0x1f17f, Class::Emoji),
    (0x1f18e, 0x1f18e, Class::Emoji),
    (0x1f191, 0x1f19a, Class::Emoji),
    (0x1f1e6, 0x1f1ff, Class::Emoji),
    (0x1f201, 0x1f202, Class::Emoji),
    (0x1f21a, 0x1f21a, Class::Emoji),
    (0x1f22f, 0x1f22f, Class::Emoji),
    (0x1f232, 0x1f23a, Class::Emoji),
    (0x1f250, 0x1f251, Class::Emoji),
    (0x1f300, 0x1f321, Class::Emoji),
    (0x1f324, 0x1f393, Class::Emoji),
    (0x1f396, 0x1f397, Class::Emoji),
    (0x1f399, 0x1f39b, Class::Emoji),
    (0x1f39e, 0x1f3f0, Class::Emoji),
    (0x1f3f3, 0x1f3f5, Class::Emoji),
    (0x1f3f7, 0x1f4fd, Class::Emoji),
    (0x1f4ff, 0x1f53d, Class::Emoji),
    (0x1f549, 0x1f54e, Class::Emoji),
    (0x1f550, 0x1f567, Class::Emoji),
    (0x1f56f, 0x1f570, Class::Emoji),
    (0x1f573, 0x1f57a, Class::Emoji),
    (0x1f587, 0x1f587, Class::Emoji),
    (0x1f58a, 0x1f58d, Class::Emoji),
    (0x1f590, 0x1f590, Class::Emoji),
    (0x1f595, 0x1f596, Class::Emoji),
    (0x1f5a4, 0x1f5a5, Class::Emoji),
    (0x1f5a8, 0x1f5a8, Class::Emoji),
    (0x1f5b1, 0x1f5b2, Class::Emoji),
    (0x1f5bc, 0x1f5bc, Class::Emoji),
    (0x1f5c2, 0x1f5c4, Class::Emoji),
    (0x1f5d1, 0x1f5d3, Class::Emoji),
    (0x1f5dc, 0x1f5de, Class::Emoji),
    (0x1f5e1, 0x1f5e1, Class::Emoji),
    (0x1f5e3, 0x1f5e3, Class::Emoji),
    (0x1f5e8, 0x1f5e8, Class::Emoji),
    (0x1f5ef, 0x1f5ef, Class::Emoji),
    (0x1f5f3, 0x1f5f3, Class::Emoji),
    (0x1f5fa, 0x1f64f, Class::Emoji),
    (0x1f680, 0x1f6c5, Class::Emoji),
    (0x1f6cb, 0x1f6d2, Class::Emoji),
    (0x1f6d5, 0x1f6d7, Class::Emoji),
    (0x1f6dc, 0x1f6e5, Class::Emoji),
    (0x1f6e9, 0x1f6e9, Class::Emoji),
    (0x1f6eb, 0x1f6ec, Class::Emoji),
    (0x1f6f0, 0x1f6f0, Class::Emoji),
    (0x1f6f3, 0x1f6fc, Class::Emoji),
    (0x1f7e0, 0x1f7eb, Class::Emoji),
    (0x1f7f0, 0x1f7f0, Class::Emoji),
    (0x1f90c, 0x1f93a, Class::Emoji),
    (0x1f93c, 0x1f945, Class::Emoji),
    (0x1f947, 0x1f9ff, Class::Emoji),
    (0x1fa70, 0x1fa7c, Class::Emoji),
    (0x1fa80, 0x1fa88, Class::Emoji),
    (0x1fa90, 0x1fabd, Class::Emoji),
    (0x1fabf, 0x1fac5, Class::Emoji),
    (0x1face, 0x1fadb, Class::Emoji),
    (0x1fae0, 0x1fae8, Class::Emoji),
    (0x1faf0, 0x1faf8, Class::Emoji),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_sorted_without_overlaps() {
        for table in [&CLASSES[..], &EMOJI[..]] {
            assert!(table.iter().all(|&(first, last, _)| first <= last));
            assert!(table.windows(2).all(|pair| pair[0].1 < pair[1].0));
        }
    }

    #[test]
    fn each_character_gets_vims_class() {
        let cases = [
            (' ', Class::Blank),
            ('\n', Class::Blank),
            ('\u{a0}', Class::Blank),
            ('\u{200b}', Class::Blank),
            ('\u{3000}', Class::Blank),
            ('a', Class::Word),
            ('_', Class::Word),
            ('é', Class::Word),
            ('×', Class::Word),
            ('µ', Class::Word),
            ('.', Class::Punctuation),
            ('ª', Class::Punctuation),
            ('²', Class::Punctuation),
            ('\u{85}', Class::Punctuation),
            ('\u{301}', Class::Word),
            ('ℕ', Class::Punctuation),
            ('→', Class::Punctuation),
            ('😀', Class::Emoji),
            ('↔', Class::Emoji),
            ('⁰', Class::Superscript),
            ('₀', Class::Subscript),
            ('日', Class::Ideograph),
            ('べ', Class::Hiragana),
            ('テ', Class::Katakana),
            ('한', Class::Hangul),
            ('、', Class::Punctuation),
            ('Ω', Class::Word),
        ];
        for (character, expected) in cases {
            assert_eq!(class(character), expected, "{character:?}");
        }
    }
}
