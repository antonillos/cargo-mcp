use std::ops::Range;

pub(super) fn mask(source: &str) -> Result<String, &'static str> {
    let (comments, commas) = scan(source.as_bytes())?;
    let mut masked = source.as_bytes().to_vec();
    for span in comments {
        masked[span].fill(b' ');
    }
    for comma in commas {
        let next = masked[comma + 1..]
            .iter()
            .find(|byte| !byte.is_ascii_whitespace());
        if matches!(next, Some(b'}' | b']')) {
            masked[comma] = b' ';
        }
    }
    String::from_utf8(masked).map_err(|_| "Invalid OpenCode JSONC encoding")
}

pub(super) fn comments(source: &str) -> Result<String, &'static str> {
    let (comments, _) = scan(source.as_bytes())?;
    Ok(comments
        .into_iter()
        .map(|span| format!("{}\n", &source[span]))
        .collect())
}

type Tokens = (Vec<Range<usize>>, Vec<usize>);

fn scan(bytes: &[u8]) -> Result<Tokens, &'static str> {
    let mut comments = Vec::new();
    let mut commas = Vec::new();
    let mut index = 0;
    while let Some(byte) = bytes.get(index) {
        let end = match byte {
            b'"' => string_end(bytes, index + 1)?,
            b'/' => {
                let end = comment_end(bytes, index)?;
                comments.push(index..end);
                end
            }
            b',' => {
                commas.push(index);
                index + 1
            }
            _ => index + 1,
        };
        index = end;
    }
    Ok((comments, commas))
}

fn string_end(bytes: &[u8], mut index: usize) -> Result<usize, &'static str> {
    while let Some(byte) = bytes.get(index) {
        match byte {
            b'"' => return Ok(index + 1),
            b'\\' => index += 2,
            _ => index += 1,
        }
    }
    Err("Unterminated string in OpenCode configuration")
}

fn comment_end(bytes: &[u8], start: usize) -> Result<usize, &'static str> {
    let tail = &bytes[start + 1..];
    match tail.first() {
        Some(b'/') => Ok(start
            + 1
            + tail
                .iter()
                .position(|byte| matches!(byte, b'\n' | b'\r'))
                .unwrap_or(tail.len())),
        Some(b'*') => tail[1..]
            .windows(2)
            .position(|pair| pair == b"*/")
            .map(|offset| start + offset + 4)
            .ok_or("Unterminated comment in OpenCode configuration"),
        _ => Err("Unexpected slash in OpenCode configuration"),
    }
}
