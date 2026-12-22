//! How the editor reads each language: colours, comments and what a word is.

use higanbana_gpui::code::{CodeEditorState, Highlighter, Language as Lexer, Token, TokenKind};
use violet_core::Language;
use violet_lang::redis;

use super::keys;
use crate::completion::redis_word;
use crate::ui::shortcuts::Command;

/// Has `editor` read `language`, its placeholder included.
pub fn apply(editor: CodeEditorState, language: Language) -> CodeEditorState {
    let (editor, start) = match language {
        Language::Sql => (editor.language(Sql(Lexer::sql())), "-- Write SQL"),
        Language::Redis => (editor.language(Redis), "# Write a command"),
        Language::Mongodb => (editor.language(mongo()), "// Write a query"),
    };
    editor.placeholder(format!(
        "{start}, then {} to run, ⌃Space completes",
        keys::hint(Command::RunStatement)
    ))
}

/// SQL as the library reads it, but for symbols beyond ASCII (`—`, `“`):
/// it cuts them in half and panics. It is given spaces in their place, as
/// many bytes long, so every token stays where it was.
struct Sql(Lexer);

impl Highlighter for Sql {
    fn highlight(&self, text: &str, out: &mut Vec<Token>) {
        let symbol = |c: char| !c.is_ascii() && !self.0.word_char(c);
        if !text.contains(symbol) {
            return self.0.highlight(text, out);
        }
        let mut plain = String::with_capacity(text.len());
        for c in text.chars() {
            if symbol(c) {
                plain.extend(std::iter::repeat_n(' ', c.len_utf8()));
            } else {
                plain.push(c);
            }
        }
        self.0.highlight(&plain, out);
    }

    fn line_comment(&self) -> Option<&str> {
        Highlighter::line_comment(&self.0)
    }

    fn word_char(&self, c: char) -> bool {
        self.0.word_char(c)
    }

    fn pairs(&self) -> &[(char, char)] {
        Highlighter::pairs(&self.0)
    }
}

/// Redis commands, read as the egui editor reads them.
struct Redis;

impl Highlighter for Redis {
    fn highlight(&self, text: &str, out: &mut Vec<Token>) {
        out.extend(redis::tokens(text).into_iter().filter_map(|token| {
            let kind = match token.kind {
                redis::TokenKind::Command => TokenKind::Keyword,
                redis::TokenKind::String => TokenKind::String,
                redis::TokenKind::Number => TokenKind::Number,
                redis::TokenKind::Comment => TokenKind::Comment,
                redis::TokenKind::Unknown | redis::TokenKind::Argument => TokenKind::Identifier,
                redis::TokenKind::Whitespace => return None,
            };
            Some(Token::new(token.range, kind))
        }));
    }

    fn line_comment(&self) -> Option<&str> {
        Some("#")
    }

    fn word_char(&self, c: char) -> bool {
        redis_word(c)
    }
}

/// The MongoDB shell: JavaScript, with `$operators` marked.
fn mongo() -> Lexer {
    Lexer::new("mongodb")
        .keywords([
            "async", "await", "break", "const", "continue", "db", "else", "for", "function", "if",
            "in", "let", "new", "of", "return", "show", "typeof", "use", "var", "while",
        ])
        .types([
            "BinData",
            "Date",
            "ISODate",
            "MaxKey",
            "MinKey",
            "NumberDecimal",
            "NumberInt",
            "NumberLong",
            "ObjectId",
            "RegExp",
            "Timestamp",
            "UUID",
        ])
        .constants(["Infinity", "NaN", "false", "null", "true", "undefined"])
        .line_comment("//")
        .block_comment("/*", "*/")
        .strings(['"', '\'', '`'])
        .word_chars(['$'])
        // A collection or field may be named as a word of the language.
        .plain_members(true)
        .prefixed('$', TokenKind::Parameter)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tokens an editor of `language` paints, but for punctuation.
    fn read(language: Language, text: &str) -> Vec<(TokenKind, String)> {
        let editor = apply(CodeEditorState::with_text(text), language);
        let mut tokens = Vec::new();
        editor.highlighter().highlight(text, &mut tokens);
        tokens
            .into_iter()
            .filter(|token| !matches!(token.kind, TokenKind::Punctuation | TokenKind::Operator))
            .map(|token| {
                let range = token.start as usize..token.end as usize;
                (token.kind, text[range].to_owned())
            })
            .collect()
    }

    fn told(tokens: &[(TokenKind, String)]) -> Vec<(TokenKind, &str)> {
        tokens
            .iter()
            .map(|(kind, text)| (*kind, text.as_str()))
            .collect()
    }

    #[test]
    fn sql_takes_symbols_beyond_ascii() {
        use TokenKind::{Comment, Identifier, Keyword, Number, String};
        let tokens = read(
            Language::Sql,
            "SELECT — “ação” → 1, '—é'\u{a0}FROM t😀 -- fim…",
        );
        assert_eq!(
            told(&tokens),
            [
                (Keyword, "SELECT"),
                (Identifier, "ação"),
                (Number, "1"),
                (String, "'—é'"),
                (Keyword, "FROM"),
                (Identifier, "t"),
                (Comment, "-- fim…"),
            ]
        );
    }

    #[test]
    fn redis_commands_are_coloured_by_place() {
        let tokens = read(
            Language::Redis,
            "# é\nCONFIG GET maxmemory\nset user:1 \"a b\" EX 60\nselect-all get",
        );
        use TokenKind::{Comment, Identifier, Keyword, Number, String};
        assert_eq!(
            told(&tokens),
            [
                (Comment, "# é"),
                (Keyword, "CONFIG"),
                (Keyword, "GET"),
                (Identifier, "maxmemory"),
                (Keyword, "set"),
                (Identifier, "user:1"),
                (String, "\"a b\""),
                (Identifier, "EX"),
                (Number, "60"),
                (Identifier, "select-all"),
                (Identifier, "get"),
            ]
        );
    }

    #[test]
    fn mongodb_is_read_as_its_shell() {
        let tokens = read(
            Language::Mongodb,
            "// all\ndb.new.find({ \"$or\": [{ a: { $gt: 1.5 } }], b: '$c', d: ObjectId(\"é\"), e: null })",
        );
        use TokenKind::*;
        assert_eq!(
            told(&tokens),
            [
                (Comment, "// all"),
                (Keyword, "db"),
                (Identifier, "new"),
                (Function, "find"),
                (Parameter, "\"$or\""),
                (Identifier, "a"),
                (Parameter, "$gt"),
                (Number, "1.5"),
                (Identifier, "b"),
                (String, "'$c'"),
                (Identifier, "d"),
                (Type, "ObjectId"),
                (String, "\"é\""),
                (Identifier, "e"),
                (Constant, "null"),
            ]
        );
        // Text cut anywhere, as it is while it is typed.
        for text in ["\"", "'$", "$", "/*", "db.", "\"$a\" :"] {
            read(Language::Mongodb, text);
        }
    }

    #[test]
    fn comments_and_words_follow_the_language() {
        let toggled = |language| {
            let mut editor = apply(CodeEditorState::with_text("x"), language);
            editor.toggle_comment();
            editor.text().to_owned()
        };
        assert_eq!(toggled(Language::Sql), "-- x");
        assert_eq!(toggled(Language::Redis), "# x");
        assert_eq!(toggled(Language::Mongodb), "// x");
        assert!(Redis.word_char(':') && !Redis.word_char(' '));
        assert!(mongo().word_char('$'));
    }
}
