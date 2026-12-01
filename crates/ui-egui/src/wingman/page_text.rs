const LINE_LIMIT: usize = 32;
const CHAR_LIMIT: usize = 2048;

pub(super) struct Chunk<'a> {
    pub lines: Vec<&'a str>,
    pub total: usize,
    pub next: Option<(usize, usize)>,
}

pub(super) fn read(text: &str, start: usize, start_char: usize) -> Result<Chunk<'_>, &'static str> {
    let total = text.lines().count();
    let mut chunk = Chunk { lines: Vec::new(), total, next: None };
    for (index, line) in text.lines().enumerate().skip(start).take(LINE_LIMIT) {
        let offset = if index == start { start_char } else { 0 };
        let rest = if offset == 0 {
            line
        } else {
            let (byte, _) = line.char_indices().nth(offset).ok_or("Character offset is outside the selected line")?;
            &line[byte..]
        };
        if let Some((end, _)) = rest.char_indices().nth(CHAR_LIMIT) {
            chunk.lines.push(&rest[..end]);
            chunk.next = Some((index, offset + CHAR_LIMIT));
            return Ok(chunk);
        }
        chunk.lines.push(rest);
    }
    let next_line = start.saturating_add(chunk.lines.len());
    chunk.next = (next_line < total).then_some((next_line, 0));
    Ok(chunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clipped_line_resumes_before_the_following_line() {
        let long = "界".repeat(CHAR_LIMIT + 1);
        let text = format!("first\n{long}\nlast");
        let first = read(&text, 0, 0).unwrap();
        let (line, offset) = first.next.unwrap();
        let rest = read(&text, line, offset).unwrap();
        assert_eq!(first.lines[0], "first");
        assert_eq!(format!("{}{}", first.lines[1], rest.lines[0]), long);
        assert_eq!(rest.lines[1], "last");
        assert!(rest.next.is_none());
    }
}
