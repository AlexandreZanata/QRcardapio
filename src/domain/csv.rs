//! Minimal RFC 4180 reader and spreadsheet-safe writer.

/// More fields than any accepted file has. Without a cap, one line of delimiters would take
/// dozens of times its size in memory.
const MAX_FIELDS: usize = 64;

/// Splits CSV text into records, yielding the 1-based line where each record starts.
/// Blank lines are skipped. A quote left open, text after a closing quote or a line with too
/// many fields is an error.
pub struct Records<'a> {
    rest: &'a str,
    delimiter: char,
    line: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Malformed(pub usize);

impl<'a> Records<'a> {
    pub fn new(text: &'a str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let header = text.lines().find(|line| !line.trim().is_empty());
        let header = header.unwrap_or_default();
        let delimiter = if header.matches(';').count() > header.matches(',').count() {
            ';'
        } else {
            ','
        };
        Self {
            rest: text,
            delimiter,
            line: 1,
        }
    }

    fn read(&mut self) -> Result<Option<(usize, Vec<String>)>, Malformed> {
        let start = self.line;
        let mut fields = Vec::new();
        let mut field = String::new();
        let mut quoted = false;
        let mut closed = false;
        let mut chars = self.rest.char_indices().peekable();
        while let Some((_, ch)) = chars.next() {
            if ch == '\n' {
                self.line += 1;
            }
            match ch {
                '"' if quoted => {
                    if chars.next_if(|&(_, next)| next == '"').is_some() {
                        field.push('"');
                    } else {
                        quoted = false;
                        closed = true;
                    }
                }
                _ if quoted => field.push(ch),
                '\r' => {}
                '\n' => {
                    let next = chars.peek().map_or(self.rest.len(), |&(at, _)| at);
                    self.rest = &self.rest[next..];
                    fields.push(field);
                    return Ok(Some((start, fields)));
                }
                _ if ch == self.delimiter => {
                    if fields.len() + 1 == MAX_FIELDS {
                        return Err(Malformed(start));
                    }
                    fields.push(std::mem::take(&mut field));
                    closed = false;
                }
                _ if closed && ch.is_whitespace() => {}
                _ if closed => return Err(Malformed(start)),
                '"' if field.trim().is_empty() => {
                    field.clear();
                    quoted = true;
                }
                _ => field.push(ch),
            }
        }
        self.rest = "";
        if quoted {
            return Err(Malformed(start));
        }
        if fields.is_empty() && field.is_empty() {
            return Ok(None);
        }
        fields.push(field);
        Ok(Some((start, fields)))
    }
}

impl Iterator for Records<'_> {
    type Item = Result<(usize, Vec<String>), Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.rest.is_empty() {
            match self.read() {
                Ok(Some((_, fields))) if fields.iter().all(|field| field.trim().is_empty()) => {}
                Ok(record) => return record.map(Ok),
                Err(error) => {
                    self.rest = "";
                    return Some(Err(error));
                }
            }
        }
        None
    }
}

/// Quotes free text for CSV and neutralizes spreadsheet formulas.
pub fn text_cell(raw: &str) -> String {
    let formula =
        raw.starts_with(['\t', '\r', '\n']) || raw.trim_start().starts_with(['=', '+', '-', '@']);
    let guard = if formula { "'" } else { "" };
    format!("\"{guard}{}\"", raw.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<(usize, Vec<String>)> {
        Records::new(text).map(Result::unwrap).collect()
    }

    #[test]
    fn reads_quotes_delimiters_and_line_numbers() {
        let rows = parse("\u{feff}a;b\r\n\"1;\"\"x\"\"\n2\";3\r\n\r\n 4 ;\n");
        assert_eq!(rows[0], (1, vec!["a".into(), "b".into()]));
        assert_eq!(rows[1], (2, vec!["1;\"x\"\n2".into(), "3".into()]));
        assert_eq!(rows[2], (5, vec![" 4 ".into(), String::new()]));
        assert_eq!(rows.len(), 3);
        assert_eq!(parse("a,b;c\n")[0].1, ["a", "b;c"]);
        assert_eq!(parse("a,b").len(), 1);
        assert!(parse("").is_empty());
        assert_eq!(Records::new("a\n\"open\n").nth(1), Some(Err(Malformed(2))));
        assert_eq!(
            parse("\n \na;b,c;d\n")[0],
            (3, vec!["a".into(), "b,c".into(), "d".into()])
        );
        assert_eq!(parse("\"a\" ,\"\",12\"\n")[0].1, ["a", "", "12\""]);
        for broken in ["\"a\"b,1", "\"a\" \"b\"", "\"\"x"] {
            let records: Vec<_> = Records::new(broken).collect();
            assert_eq!(records, [Err(Malformed(1))], "{broken}");
        }
    }

    #[test]
    fn caps_the_fields_of_one_line() {
        assert_eq!(parse(&",".repeat(MAX_FIELDS - 1)).len(), 0);
        let widest = format!("x{}", ",".repeat(MAX_FIELDS - 1));
        assert_eq!(parse(&widest)[0].1.len(), MAX_FIELDS);
        assert_eq!(
            Records::new(&",".repeat(MAX_FIELDS)).next(),
            Some(Err(Malformed(1)))
        );
    }

    #[test]
    fn neutralizes_formulas() {
        assert_eq!(text_cell("=cmd|'/c calc'!A1"), "\"'=cmd|'/c calc'!A1\"");
        for raw in ["+1", "-1", "@x", "\tx", "  =1"] {
            assert!(text_cell(raw).starts_with("\"'"), "{raw}");
        }
        assert_eq!(text_cell("Pão \"da casa\""), "\"Pão \"\"da casa\"\"\"");
    }
}
