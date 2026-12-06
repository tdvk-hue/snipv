use crate::annotations::RectF;

#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub rect: RectF,
    pub block_num: i32,
    pub par_num: i32,
    pub line_num: i32,
    pub conf: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OcrDocument {
    pub words: Vec<OcrWord>,
}

impl OcrDocument {
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn word_at(&self, pt: (f64, f64)) -> Option<usize> {
        self.words.iter().position(|w| {
            pt.0 >= w.rect.x - 2.0
                && pt.0 <= w.rect.right() + 2.0
                && pt.1 >= w.rect.y - 2.0
                && pt.1 <= w.rect.bottom() + 2.0
        })
    }

    pub fn words_in_rect(&self, sel: RectF) -> Vec<usize> {
        self.words
            .iter()
            .enumerate()
            .filter(|(_, w)| w.rect.intersects(sel))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn all_text(&self) -> String {
        let all: Vec<usize> = (0..self.words.len()).collect();
        self.text_for_indices(&all)
    }

    pub fn text_for_indices(&self, indices: &[usize]) -> String {
        let mut out = String::new();
        let mut prev: Option<(i32, i32, i32)> = None;
        for &idx in indices {
            let Some(w) = self.words.get(idx) else {
                continue;
            };
            let key = (w.block_num, w.par_num, w.line_num);
            if let Some(p) = prev {
                if p.0 != key.0 || p.1 != key.1 {
                    out.push_str("\n\n");
                } else if p.2 != key.2 {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            out.push_str(&w.text);
            prev = Some(key);
        }
        out
    }

    /// Detects email addresses and phone numbers (including multi-token Norwegian/international
    /// phone numbers like `+47 412 34 567` or `98 76 54 32`) for Windows 11's Quick Redact.
    pub fn detect_sensitive_rects(&self) -> Vec<RectF> {
        let mut rects = Vec::new();
        let mut used = vec![false; self.words.len()];

        // 1. Email addresses (single token containing '@' and a domain dot)
        for (i, w) in self.words.iter().enumerate() {
            let cleaned = trim_outer_punct(&w.text);
            if looks_like_email(cleaned) {
                used[i] = true;
                rects.push(pad_rect(w.rect, 3.0));
            }
        }

        // 2. Single or contiguous same-line phone number sequences
        let mut i = 0;
        while i < self.words.len() {
            if used[i] || !is_phone_token(&self.words[i].text) {
                i += 1;
                continue;
            }
            let line_key = (
                self.words[i].block_num,
                self.words[i].par_num,
                self.words[i].line_num,
            );
            let mut j = i;
            let mut total_digits = count_digits(&self.words[i].text);
            let mut combined = self.words[i].rect;
            while j + 1 < self.words.len() {
                let next = &self.words[j + 1];
                if used[j + 1]
                    || (next.block_num, next.par_num, next.line_num) != line_key
                    || !is_phone_token(&next.text)
                {
                    break;
                }
                let gap = next.rect.x - combined.right();
                if gap < -next.rect.h * 0.25 || gap > next.rect.h * 1.4 {
                    break;
                }
                let next_digits = count_digits(&next.text);
                if total_digits + next_digits > 15 {
                    break;
                }
                total_digits += next_digits;
                combined = union_rect(combined, next.rect);
                j += 1;
                if total_digits == 15 {
                    break;
                }
            }
            if (8..=15).contains(&total_digits) {
                for k in i..=j {
                    used[k] = true;
                }
                rects.push(pad_rect(combined, 3.0));
                i = j + 1;
            } else {
                i += 1;
            }
        }

        rects
    }
}

/// Parses Tesseract's TSV output (`tesseract img.png stdout -l nor+eng --psm 3 tsv`).
pub fn parse_tesseract_tsv(tsv: &str) -> OcrDocument {
    let mut words = Vec::new();
    for (line_idx, line) in tsv.lines().enumerate() {
        if line_idx == 0 && line.starts_with("level\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let Ok(level) = cols[0].trim().parse::<i32>() else {
            continue;
        };
        if level != 5 {
            continue;
        }
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }
        let conf = cols[10].trim().parse::<f32>().unwrap_or(-1.0);
        if !conf.is_finite() || conf < 15.0 {
            continue;
        }
        let Ok(block_num) = cols[2].trim().parse::<i32>() else {
            continue;
        };
        let Ok(par_num) = cols[3].trim().parse::<i32>() else {
            continue;
        };
        let Ok(line_num) = cols[4].trim().parse::<i32>() else {
            continue;
        };
        let Ok(left) = cols[6].trim().parse::<f64>() else {
            continue;
        };
        let Ok(top) = cols[7].trim().parse::<f64>() else {
            continue;
        };
        let Ok(width) = cols[8].trim().parse::<f64>() else {
            continue;
        };
        let Ok(height) = cols[9].trim().parse::<f64>() else {
            continue;
        };
        if !left.is_finite()
            || !top.is_finite()
            || !width.is_finite()
            || !height.is_finite()
            || width < 1.0
            || height < 1.0
        {
            continue;
        }
        words.push(OcrWord {
            text: text.to_string(),
            rect: RectF {
                x: left,
                y: top,
                w: width,
                h: height,
            },
            block_num,
            par_num,
            line_num,
            conf,
        });
    }
    OcrDocument { words }
}

fn trim_outer_punct(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\''))
}

fn looks_like_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !local.contains(char::is_whitespace)
        && !domain.contains(char::is_whitespace)
}

fn looks_like_date(s: &str) -> bool {
    for sep in ['-', '.', '/'] {
        let parts: Vec<&str> = s.split(sep).collect();
        if parts.len() == 3 {
            if let (Ok(a), Ok(b), Ok(c)) = (
                parts[0].parse::<u32>(),
                parts[1].parse::<u32>(),
                parts[2].parse::<u32>(),
            ) {
                // YYYY-MM-DD / YYYY.MM.DD
                if parts[0].len() == 4 && (1900..=2100).contains(&a) && (1..=12).contains(&b) && (1..=31).contains(&c) {
                    return true;
                }
                // DD.MM.YYYY / DD-MM-YYYY
                if parts[2].len() == 4 && (1..=31).contains(&a) && (1..=12).contains(&b) && (1900..=2100).contains(&c) {
                    return true;
                }
            }
        }
    }
    false
}

fn looks_like_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 || !parts.iter().all(|p| !p.is_empty() && p.parse::<u8>().is_ok()) {
        return false;
    }
    // "22.33.44.55" is how Norwegian phone numbers are often written (four pairs). When in
    // doubt, hide it: wrongly hiding an address is harmless, missing a phone number is not.
    !parts.iter().all(|p| p.len() == 2)
}

fn is_phone_token(raw: &str) -> bool {
    let s = trim_outer_punct(raw);
    if s.is_empty() || looks_like_date(s) || looks_like_ipv4(s) {
        return false;
    }
    let digits = count_digits(s);
    if digits == 0 {
        return false;
    }
    s.chars().all(|c| {
        c.is_ascii_digit()
            || matches!(
                c,
                '+' | '-'
                    | '('
                    | ')'
                    | '.'
                    | '\u{2010}'
                    | '\u{2011}'
                    | '\u{2012}'
                    | '\u{2013}'
                    | '\u{2014}'
                    | '\u{2212}'
            )
    })
}

fn count_digits(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_digit()).count()
}

fn union_rect(a: RectF, b: RectF) -> RectF {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.right().max(b.right());
    let y1 = a.bottom().max(b.bottom());
    RectF {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

fn pad_rect(r: RectF, pad: f64) -> RectF {
    RectF {
        x: (r.x - pad).max(0.0),
        y: (r.y - pad).max(0.0),
        w: r.w + pad * 2.0,
        h: r.h + pad * 2.0,
    }
}

/// Sample OCR word boxes aligned with `generate_sample_desktop_rgba(920, 560, ...)`
/// for headless `--render-preview --text-actions`.
pub fn sample_ocr_document() -> OcrDocument {
    let mk = |text: &str, x: f64, y: f64, w: f64, h: f64, line_num: i32| OcrWord {
        text: text.to_string(),
        rect: RectF { x, y, w, h },
        block_num: 1,
        par_num: 1,
        line_num,
        conf: 95.0,
    };
    OcrDocument {
        words: vec![
            mk("Quarterly", 124.0, 125.0, 108.0, 24.0, 1),
            mk("Release", 238.0, 125.0, 88.0, 24.0, 1),
            mk("Notes", 332.0, 125.0, 68.0, 24.0, 1),
            mk("Stue-PC", 422.0, 125.0, 96.0, 24.0, 1),
            mk("Highlighted", 136.0, 173.0, 88.0, 18.0, 2),
            mk("text", 229.0, 173.0, 32.0, 18.0, 2),
            mk("stays", 266.0, 173.0, 38.0, 18.0, 2),
            mk("crisp", 309.0, 173.0, 38.0, 18.0, 2),
            mk("and", 352.0, 173.0, 28.0, 18.0, 2),
            mk("easy", 385.0, 173.0, 34.0, 18.0, 2),
            mk("to", 424.0, 173.0, 16.0, 18.0, 2),
            mk("read.", 445.0, 173.0, 38.0, 18.0, 2),
        ],
    }
}
