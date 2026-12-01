//! Emphasis healing.
//!
//! [`handle_incomplete_emphasis`] closes emphasis that is still streaming by
//! matching delimiter runs the way micromark does, then trying the closest
//! candidate closers and keeping the one that leaves the fewest markers
//! literal. The engine is split into the delimiter matcher
//! ([`delimiters`]) and the healing policy ([`handlers`]), a direct port of
//! `emphasis-delimiters.ts` and `emphasis-handlers.ts`.

pub mod delimiters;
mod handlers;

pub use handlers::{EmphasisFlags, handle_incomplete_emphasis};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remend;

    const EMPHASIS: EmphasisFlags = EmphasisFlags {
        bold: true,
        bold_italic: true,
        inline_code: true,
        inline_math: false,
        italic: true,
        strikethrough: true,
    };

    fn flags(inline_math: bool) -> EmphasisFlags {
        EmphasisFlags {
            inline_math,
            ..EMPHASIS
        }
    }

    fn text(value: &str) -> Vec<u16> {
        value.encode_utf16().collect()
    }

    fn string(value: &[u16]) -> String {
        String::from_utf16(value).unwrap()
    }

    fn heal(value: &str) -> String {
        string(&handle_incomplete_emphasis(&text(value), EMPHASIS))
    }

    fn heal_with(value: &str, inline_math: bool) -> String {
        string(&handle_incomplete_emphasis(
            &text(value),
            flags(inline_math),
        ))
    }

    #[track_caller]
    fn unchanged(value: &str) {
        assert_eq!(heal(value), value);
    }

    #[track_caller]
    fn closes(input: &str, expected: &str) {
        let healed = heal(input);
        assert_eq!(healed, expected);
        // Healing is idempotent
        assert_eq!(heal(&healed), healed);
    }

    #[test]
    fn completes_incomplete_bold() {
        closes("Text with **bold", "Text with **bold**");
        closes("**incomplete", "**incomplete**");
        closes("**first** and **second", "**first** and **second**");
        closes("Here is some **bold tex", "Here is some **bold tex**");
        closes("A **partial", "A **partial**");
    }

    #[test]
    fn keeps_complete_bold() {
        unchanged("Text with **bold text**");
        unchanged("**bold1** and **bold2**");
    }

    #[test]
    fn completes_a_half_complete_bold_closer() {
        closes("**xxx*", "**xxx**");
        closes("**bold text*", "**bold text**");
        closes("Text with **bold*", "Text with **bold**");
        closes("This is **bold text*", "This is **bold text**");
    }

    #[test]
    fn completes_incomplete_bold_italic() {
        closes("Text with ***bold-italic", "Text with ***bold-italic***");
        closes("***incomplete", "***incomplete***");
        closes("***first*** and ***second", "***first*** and ***second***");
        closes("*italic* **bold** ***both", "*italic* **bold** ***both***");
        closes("***Starting bold-italic", "***Starting bold-italic***");
        unchanged("***first*** and ***second***");
        unchanged("Text with ***bold and italic text***");
    }

    #[test]
    fn completes_incomplete_italic_asterisk() {
        closes("Text with *italic", "Text with *italic*");
        closes("*incomplete", "*incomplete*");
        closes("**bold** and *italic", "**bold** and *italic*");
        closes("This is *italic", "This is *italic*");
        unchanged("Text with *italic text*");
        unchanged("*word* and more text");
    }

    #[test]
    fn completes_incomplete_italic_underscore() {
        closes("Text with _italic", "Text with _italic_");
        closes("_incomplete", "_incomplete_");
        closes("__bold__ and _italic", "__bold__ and _italic_");
        closes("Text with __italic", "Text with __italic__");
        closes("__first__ and __second", "__first__ and __second__");
        unchanged("Text with __italic text__");
        unchanged("Text with _italic text_");
        closes("Text with _italic\n", "Text with _italic_\n");
        // A blank line ends the paragraph, so the opener can no longer close
        unchanged("_incomplete\n\n");
        closes("Start _text\n", "Start _text_\n");
    }

    #[test]
    fn completes_a_half_complete_underscore_closer() {
        closes("__xxx_", "__xxx__");
        closes("__bold text_", "__bold text__");
        closes("Text with __bold_", "Text with __bold__");
        closes("This is __bold text_", "This is __bold text__");
    }

    #[test]
    fn completes_incomplete_strikethrough() {
        closes("Text with ~~strike", "Text with ~~strike~~");
        closes("~~incomplete", "~~incomplete~~");
        closes("~~first~~ and ~~second", "~~first~~ and ~~second~~");
        unchanged("Text with ~~strikethrough text~~");
        unchanged("~~strike1~~ and ~~strike2~~");
    }

    #[test]
    fn completes_a_half_complete_tilde_closer() {
        closes("~~xxx~", "~~xxx~~");
        closes("~~strike text~", "~~strike text~~");
        closes("Text with ~~strike~", "Text with ~~strike~~");
        closes("This is ~~strikethrough~", "This is ~~strikethrough~~");
    }

    #[test]
    fn leaves_intraword_asterisks_literal() {
        unchanged("234234*123");
        unchanged("hello*world");
        unchanged("test*123*test");
        unchanged("abc*123");
        unchanged("123*abc");
        unchanged("foo*bar");
        unchanged("*foo*bar");
        unchanged("this is *real*ly good");
        unchanged("이것은 *기울임*으로 표시");
        unchanged("5*6*78");
        unchanged("*foo*bar*");
        unchanged("a *b*c*");
        unchanged("a *b*c* d");
        unchanged("*b*c*");
        unchanged("*a* b*");
        unchanged("a *b* c*");
        unchanged("*a*b*c*d");
        unchanged("x *y*z w");
        unchanged("before *a*b after *c*");
        unchanged("*foo* bar*baz");
    }

    #[test]
    fn continues_an_active_intraword_chain() {
        closes("*foo*bar*baz", "*foo*bar*baz*");
        closes("*file*name*ext", "*file*name*ext*");
        closes("before *a*b after *c", "before *a*b after *c*");
        closes("*기울임*으로 *another", "*기울임*으로 *another*");
    }

    #[test]
    fn handles_escaped_asterisks_and_underscores() {
        closes(
            "\\*escaped asterisk and *italic",
            "\\*escaped asterisk and *italic*",
        );
        closes("*start \\* middle \\* end", "*start \\* middle \\* end*");
        closes(
            "_italic with some_var_name inside",
            "_italic with some_var_name inside_",
        );
        closes(
            "test_var and _incomplete italic",
            "test_var and _incomplete italic_",
        );
        unchanged("some\\_text_with_underscores");
        closes(
            "\\_escaped\\_ and _unescaped",
            "\\_escaped\\_ and _unescaped_",
        );
        closes(
            "Start \\_escaped\\_ middle _incomplete",
            "Start \\_escaped\\_ middle _incomplete_",
        );
        unchanged("\\_fully\\_escaped\\_");
        unchanged("\\_escaped\\_ _complete_ pair");
    }

    #[test]
    fn handles_word_internal_underscores() {
        unchanged("some_variable_name");
        unchanged("test_123_value");
        unchanged("café_price");
        unchanged("naïve_approach");
        closes("_start with underscore", "_start with underscore_");
        unchanged("fields user__id and org__id are join keys");
        closes("Use snake__case and __bold", "Use snake__case and __bold__");
        unchanged("the value of some__field is set");
        closes("`obj__attr` and __bold", "`obj__attr` and __bold__");
        unchanged("**bold snake__case text** and more");
        unchanged("a ____ b");
        unchanged("text\n\n___\n");
        unchanged("___both___ done");
    }

    #[test]
    fn gates_underscore_delimiter_matching() {
        unchanged("__ foo");
        unchanged("_a *_a");
        unchanged("a __ b \\__c");
        unchanged("__ \\__alph");
        unchanged("\\_____\\a");
        unchanged("a__.");
        unchanged("__ a__ a");
        unchanged("__a____.a");
        closes("a __ b __bold", "a __ b __bold__");
        closes("\\__._a", "\\__._a_");
        closes("__\\__ a", "__\\__ a_");
        closes("__`x", "__`x`__");
        closes("__`x\\", "__`x\\`__");
        unchanged("\\___bold");
        closes("\\\\__bold", "\\\\__bold__");
    }

    #[test]
    fn keeps_literal_markers() {
        unchanged("**Note:**This is important.");
        unchanged("**注意：**这是重要的。");
        unchanged("Matches *.ts and *.tsx files");
        unchanged("Fields _id, _rev, _key");
        unchanged("hello**world");
        unchanged("Can we discuss ______? It is");
        unchanged("电话：__________（可向");
        unchanged("Watch \"M*A*S*H\" for the");
        unchanged("Use operators (+, -, *, /), equals, and");
        unchanged("int f(car *cars, int n) {\n  return");
        unchanged("使用A*算法");
        unchanged("[*a](u)");
        unchanged("[[](u)~~](u)~~]");
        unchanged("words user_name may_contain_underscores");
    }

    #[test]
    fn handles_unicode_text() {
        closes("这是**粗体", "这是**粗体**");
        unchanged("คำ**ที่**ดี");
    }

    #[test]
    fn closes_in_nesting_order() {
        closes("**bold ~~strike", "**bold ~~strike~~**");
        closes("~~strike **bold *italic", "~~strike **bold *italic***~~");
        closes("**a_~~*~~*", "**a_~~*~~***");
        closes("**bold and *italic", "**bold and *italic***");
        closes("*italic with **bold", "*italic with **bold***");
        closes("~~strike with **bold", "~~strike with **bold**~~");
        closes(
            "combined **_bold and italic",
            "combined **_bold and italic_**",
        );
        closes("**_text", "**_text_**");
        closes("_italic and **bold", "_italic and **bold**_");
        closes("**bold with $x^2", "**bold with $x^2**");
        unchanged("**bold *italic* text** and `code`");
        unchanged("**bold and *italic*** text");
        unchanged("Combined **bold and *italic*** text");
        unchanged("test **bold and *italic*** end");
        unchanged("- Combined **bold and *italic*** text");
    }

    #[test]
    fn pairs_within_one_block() {
        closes("1. **a\n2. **b", "1. **a\n2. **b**");
        closes("**Summary\n\nThe *quick", "**Summary\n\nThe *quick*");
        closes("> **a\n\n> **b", "> **a\n\n> **b**");
        unchanged("- **text\nmore text");
        closes("**Note:**This is **imp", "**Note:**This is **imp**");
        closes(
            "**机器学习（ML）**是一个分支，能够**从数",
            "**机器学习（ML）**是一个分支，能够**从数**",
        );
        closes("[*](u)~~*~~*a", "[*](u)~~*~~*a~~");
        closes("**-----", "**-----**");
    }

    #[test]
    fn treats_a_lone_dollar_as_text() {
        closes("Pay $50 now, then **$1,15", "Pay $50 now, then **$1,15**");
        closes(
            "From $5 to $9 and $12.\n\n**Total: $276.",
            "From $5 to $9 and $12.\n\n**Total: $276.**",
        );
        closes("$$x**2$$ is **big", "$$x**2$$ is **big**");
    }

    #[test]
    fn hides_markers_inside_inline_math_when_opted_in() {
        assert_eq!(
            heal_with("Pay $a **b$ and **c", true),
            "Pay $a **b$ and **c**"
        );
    }

    #[test]
    fn respects_link_label_scope() {
        closes("[*outer [inner](u)](v)", "[*outer [inner](u)](v)*");
        unchanged("[*outer ![inner](u)](v)");
        closes("[*outer \\![inner](u)](v)", "[*outer \\![inner](u)](v)*");
        unchanged("[one](u) [*two](v)");
        closes(
            "[*outer [inner](u)](v) [*next](w)",
            "[*outer [inner](u)](v) [*next](w)*",
        );
    }

    #[test]
    fn works_with_code_spans() {
        closes("**bold with `code", "**bold with `code`**");
        closes("***bold-italic with `code", "***bold-italic with `code`***");
        closes(
            "**bold *italic `code ~~strike",
            "**bold *italic `code ~~strike`***",
        );
        unchanged("`**bold`");
        unchanged("`*italic`");
        unchanged("`~~strikethrough`");
        closes("`code` **bold", "`code` **bold**");
        closes("\\`not code\\` **bold", "\\`not code\\` **bold**");
        closes("\\` *italic", "\\` *italic*");
        unchanged("Use `variable_name` in your code");
    }

    #[test]
    fn handles_escaped_emphasis_markers() {
        closes("**a\\**b", "**a\\**b**");
        unchanged("\\~~strike");
        closes("\\\\**bold", "\\\\**bold**");
        closes("\\\\~~strike", "\\\\~~strike~~");
        closes("\\\\*foo", "\\\\*foo*");
        closes("\\\\_foo", "\\\\_foo_");
    }

    #[test]
    fn heals_through_the_default_pipeline() {
        fn pipeline(value: &str) -> String {
            string(&remend(&text(value)))
        }
        assert_eq!(pipeline("A **partial"), "A **partial**");
        assert_eq!(pipeline("**foo\\"), "**foo\\\\**");
        assert_eq!(pipeline("*foo\\"), "*foo\\\\*");
        assert_eq!(pipeline("_foo\\"), "_foo\\\\_");
        assert_eq!(pipeline("__foo\\"), "__foo\\\\__");
        assert_eq!(pipeline("~~foo\\"), "~~foo\\\\~~");
        assert_eq!(pipeline("___.\\"), "___.\\\\___");
        assert_eq!(pipeline("**foo \\"), "**foo \\\\**");
        assert_eq!(pipeline("plain text\\"), "plain text\\");
        assert_eq!(pipeline("______\n__\\"), "______\n__\\\\__");
        assert_eq!(pipeline("**foo\\\\"), "**foo\\\\**");
        assert_eq!(pipeline("`foo\\"), "`foo\\`");
        assert_eq!(pipeline("\\\\``a"), "\\\\``a``");
    }

    #[test]
    fn healing_is_idempotent_over_a_corpus() {
        let corpus = [
            "**bold",
            "*italic",
            "_italic",
            "__bold",
            "~~strike",
            "**bold and *italic",
            "~~strike **bold *italic",
            "**bold with `code",
            "**Note:**This is **imp",
            "**机器学习（ML）**是一个分支，能够**从数",
            "[*outer [inner](u)](v)",
            "*foo*bar*baz",
            "__`x",
            "\\__._a",
            "\\\\``a",
            "Pay $50 now, then **$1,15",
        ];
        for input in corpus {
            let once = heal(input);
            assert_eq!(heal(&once), once, "input: {input:?}");
        }
    }

    #[test]
    fn odd_and_empty_input_never_panics() {
        assert_eq!(heal(""), "");
        for units in [
            vec![0xD83D],
            vec![0xDE00],
            vec![0xD83D, b'*' as u16, 0xDE00],
            vec![b'*' as u16],
            vec![b'*' as u16, b'*' as u16],
            vec![b'\\' as u16],
            vec![b'~' as u16],
            vec![b'_' as u16],
        ] {
            let healed = handle_incomplete_emphasis(&units, EMPHASIS);
            let healed_again = handle_incomplete_emphasis(&healed, EMPHASIS);
            assert_eq!(healed, healed_again);
        }
    }
}
