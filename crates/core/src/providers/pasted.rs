//! What a user pasted to sign in, as the answer a provider reads: the `Cookie` header's value when they
//! copied a whole request from a browser's developer tools (its headers, or "Copy as cURL" for bash or
//! Windows' cmd), and anything else as it is (a header's value, a cookies.txt file, a token).

/// The cookies in `text` when it is a copied request, else `text` as it is.
pub(crate) fn sign_in_answer(text: &str) -> String {
    let trimmed = text.trim();
    let cookies = match trimmed.strip_prefix("curl ") {
        Some(_) => curl_cookies(trimmed),
        None => header_cookies(trimmed),
    };
    cookies.unwrap_or_else(|| text.to_string())
}

/// The value of the `Cookie` line in a block of request headers.
fn header_cookies(text: &str) -> Option<String> {
    text.lines().find_map(|line| cookie_value(line.trim())).map(str::to_string)
}

/// The value of `line` when it is a `Cookie` header, in any case.
fn cookie_value(line: &str) -> Option<&str> {
    let (name, value) = line.split_once(':')?;
    name.trim().eq_ignore_ascii_case("cookie").then(|| value.trim())
}

/// The cookies a cURL command sends: its `-b`/`--cookie` argument or its `Cookie` header.
fn curl_cookies(command: &str) -> Option<String> {
    let words = curl_words(command);
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-b" | "--cookie" => return words.next().cloned(),
            "-H" | "--header" => {
                if let Some(value) = words.next().and_then(|h| cookie_value(h)) {
                    return Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

/// `command`'s words as a shell reads them: bash's quoting ('…', "…", $'…', `\` at a line's end), or
/// cmd's, where `^` escapes the next character.
fn curl_words(command: &str) -> Vec<String> {
    let cmd = command.contains("^\"");
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '^' if cmd => match chars.next() {
                Some('"') => {
                    let w = word.get_or_insert_with(String::new);
                    while let Some(q) = chars.next() {
                        match q {
                            '^' => match chars.next() {
                                Some('"') | None => break,
                                Some(n) => w.push(n),
                            },
                            q => w.push(q),
                        }
                    }
                }
                Some('\n' | '\r') | None => {}
                Some(n) => word.get_or_insert_with(String::new).push(n),
            },
            '\\' if !cmd && matches!(chars.peek(), Some('\n' | '\r')) => {}
            '\'' if !cmd => word.get_or_insert_with(String::new).extend(chars.by_ref().take_while(|&q| q != '\'')),
            '$' if !cmd && chars.peek() == Some(&'\'') => {
                chars.next();
                let w = word.get_or_insert_with(String::new);
                while let Some(q) = chars.next() {
                    match q {
                        '\'' => break,
                        '\\' => w.extend(chars.next()),
                        q => w.push(q),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' if !cmd => w.extend(chars.next()),
                        q => w.push(q),
                    }
                }
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::sign_in_answer;

    #[test]
    fn a_copied_request_gives_its_cookies() {
        let cases = [
            ("SID=a; HSID=b", "SID=a; HSID=b"),
            ("POST /youtubei/v1/browse HTTP/2\nHost: music.youtube.com\nCookie: SID=a; HSID=b\nOrigin: https://music.youtube.com", "SID=a; HSID=b"),
            (":authority: music.youtube.com\r\naccept: */*\r\ncookie: SID=a; HSID=b\r\n", "SID=a; HSID=b"),
            ("curl --url 'https://music.youtube.com/youtubei/v1/browse' \\\n  -H 'accept: */*' \\\n  -b 'SID=a; HSID=b' \\\n  --data-raw $'{\"a\":\"it\\'s\"}'", "SID=a; HSID=b"),
            ("curl 'https://music.youtube.com/youtubei/v1/browse' -H 'Cookie: SID=a; HSID=b' --data-raw '{}'", "SID=a; HSID=b"),
            ("curl \"https://music.youtube.com/\" --cookie \"SID=a; HSID=b\"", "SID=a; HSID=b"),
            ("curl ^\"https://music.youtube.com/youtubei/v1/browse^\" ^\r\n  -H ^\"accept: */*^\" ^\r\n  -b ^\"SID=a; HSID=b^%^3D^\" ^\r\n  --data-raw ^\"^{^}^\"", "SID=a; HSID=b%3D"),
            (".youtube.com\tTRUE\t/\tTRUE\t0\tSID\ta", ".youtube.com\tTRUE\t/\tTRUE\t0\tSID\ta"),
            ("curl 'https://music.youtube.com/'", "curl 'https://music.youtube.com/'"),
        ];
        for (pasted, answer) in cases {
            assert_eq!(sign_in_answer(pasted), answer, "{pasted}");
        }
    }
}
