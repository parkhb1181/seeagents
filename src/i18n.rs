//! Languages for the few texts that are still built on the server (advisor
//! reasons, timeline titles, the `cook` / `status` CLI text). Everything new is
//! returned as codes + params and translated by the web UI instead.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ko,
    En,
    Ja,
    ZhCn,
}

impl Lang {
    /// `ko` | `en` | `ja` | `zh-CN` (case-insensitive, region suffixes accepted).
    /// Anything else, including an empty value, falls back to English.
    pub fn parse(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
        match lower.split('-').next().unwrap_or("") {
            "ko" => Lang::Ko,
            "ja" => Lang::Ja,
            "zh" => Lang::ZhCn,
            _ => Lang::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Ko => "ko",
            Lang::En => "en",
            Lang::Ja => "ja",
            Lang::ZhCn => "zh-CN",
        }
    }

    /// Pick the template for this language. Order: ko, en, ja, zh-CN.
    pub fn pick(self, texts: [&'static str; 4]) -> &'static str {
        match self {
            Lang::Ko => texts[0],
            Lang::En => texts[1],
            Lang::Ja => texts[2],
            Lang::ZhCn => texts[3],
        }
    }

    /// Fill `{0}`, `{1}`, ... in the template of this language.
    pub fn fill(self, texts: [&'static str; 4], args: &[&dyn std::fmt::Display]) -> String {
        fill(self.pick(texts), args)
    }
}

/// Replace `{N}` placeholders with `args[N]`. Unknown placeholders are kept as written.
pub fn fill(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open + 1..];
        match tail.find('}') {
            Some(close) => match tail[..close]
                .parse::<usize>()
                .ok()
                .and_then(|i| args.get(i))
            {
                Some(value) => {
                    out.push_str(&value.to_string());
                    rest = &tail[close + 1..];
                }
                None => {
                    out.push('{');
                    rest = tail;
                }
            },
            None => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_languages_and_falls_back_to_english() {
        assert_eq!(Lang::parse("ko"), Lang::Ko);
        assert_eq!(Lang::parse("KO-kr"), Lang::Ko);
        assert_eq!(Lang::parse("ja"), Lang::Ja);
        assert_eq!(Lang::parse("zh-CN"), Lang::ZhCn);
        assert_eq!(Lang::parse("zh_cn"), Lang::ZhCn);
        assert_eq!(Lang::parse("en-US"), Lang::En);
        for unknown in ["", "fr", "system", "klingon"] {
            assert_eq!(Lang::parse(unknown), Lang::En);
        }
        assert_eq!(Lang::ZhCn.code(), "zh-CN");
    }

    #[test]
    fn fill_replaces_numbered_placeholders_only() {
        assert_eq!(fill("{0} of {1} ({0})", &[&3, &"x"]), "3 of x (3)");
        assert_eq!(
            fill("keep {9} and {name} and {", &[&1]),
            "keep {9} and {name} and {"
        );
        let texts = ["{0}개", "{0} items", "{0}件", "{0} 个"];
        assert_eq!(Lang::Ja.fill(texts, &[&2]), "2件");
        assert_eq!(Lang::parse("xx").fill(texts, &[&2]), "2 items");
    }
}
