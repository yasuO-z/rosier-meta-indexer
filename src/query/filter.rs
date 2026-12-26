//! Structured search clauses, lightweight in-memory AI metadata, detailed
//! filter model, and ComfyUI node filter rules.
//!
//! Lives under `src/query/` (no `gpui`, `db`, `library`, or `ai_meta` imports)
//! so `tests/architecture.rs` keeps the dependency graph strictly acyclic.

/// Lightweight AI metadata kept in memory for instant filtering across large
/// libraries without touching SQLite on every keystroke.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemMeta {
    pub tool: Box<str>,
    pub prompt_fold: Box<str>,
    pub negative_fold: Box<str>,
    pub steps: Option<i64>,
    pub sampler: Option<Box<str>>,
    pub cfg_scale: Option<f64>,
    pub seed: Option<i64>,
    pub model: Option<Box<str>>,
    pub model_hash: Option<Box<str>>,
    pub aesthetic: Option<f64>,
    pub hypernet: Option<Box<str>>,
    pub hypernet_str: Option<f64>,
    pub no_metadata: bool,
}

/// Borrowed view of a library item passed to `Clause::matches`.
pub struct ItemView<'a> {
    pub rel_key: &'a str,
    pub full_path: &'a str,
    pub folder: &'a str,
    /// `0 = Image`, `1 = Video`, `2 = Book`.
    pub kind: u8,
    pub timestamp: i64,
    pub shape: Option<(u32, u32)>,
    pub rating: u8,
    pub favorite: bool,
    pub nsfw: bool,
    pub tags: &'a [&'a str],
    pub model_aliases: &'a [&'a str],
    pub prompt_fold: &'a str,
    pub meta: Option<&'a ItemMeta>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    fn cmp_i64(self, lhs: i64, rhs: i64) -> bool {
        match self {
            Self::Eq => lhs == rhs,
            Self::Ne => lhs != rhs,
            Self::Lt => lhs < rhs,
            Self::Le => lhs <= rhs,
            Self::Gt => lhs > rhs,
            Self::Ge => lhs >= rhs,
        }
    }

    fn cmp_f64(self, lhs: f64, rhs: f64) -> bool {
        const EPS: f64 = 1e-4;
        match self {
            Self::Eq => (lhs - rhs).abs() <= EPS,
            Self::Ne => (lhs - rhs).abs() > EPS,
            Self::Lt => lhs < rhs - EPS,
            Self::Le => lhs <= rhs + EPS,
            Self::Gt => lhs > rhs + EPS,
            Self::Ge => lhs >= rhs - EPS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntExpr {
    Op(CmpOp, i64),
    Range(i64, i64),
}

impl IntExpr {
    fn matches(self, v: i64) -> bool {
        match self {
            Self::Op(op, rhs) => op.cmp_i64(v, rhs),
            Self::Range(lo, hi) => (lo.min(hi)..=lo.max(hi)).contains(&v),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FloatExpr {
    Op(CmpOp, f64),
    Range(f64, f64),
}

impl FloatExpr {
    fn matches(self, v: f64) -> bool {
        match self {
            Self::Op(op, rhs) => op.cmp_f64(v, rhs),
            Self::Range(lo, hi) => {
                let (lo, hi) = (lo.min(hi), lo.max(hi));
                v >= lo - 1e-4 && v <= hi + 1e-4
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeedExpr {
    Exact(i64),
    Range(i64, i64),
    Pattern(String),
}

impl SeedExpr {
    fn matches(&self, seed: i64) -> bool {
        match self {
            Self::Exact(v) => seed == *v,
            Self::Range(lo, hi) => ((*lo).min(*hi)..=(*lo).max(*hi)).contains(&seed),
            Self::Pattern(pat) => wildcard_match(pat, &seed.to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeExpr {
    Dims(Option<u32>, Option<u32>),
    Portrait,
    Landscape,
    Square,
    Ratio(u32, u32),
}

impl SizeExpr {
    fn matches(self, shape: Option<(u32, u32)>) -> bool {
        let Some((w, h)) = shape.filter(|&(w, h)| w > 0 && h > 0) else {
            return false;
        };
        match self {
            Self::Dims(ew, eh) => ew.is_none_or(|x| x == w) && eh.is_none_or(|y| y == h),
            Self::Portrait => h > w,
            Self::Landscape => w > h,
            Self::Square => w == h,
            Self::Ratio(rw, rh) => {
                if rw == 0 || rh == 0 {
                    return false;
                }
                let actual = f64::from(w) / f64::from(h);
                let target = f64::from(rw) / f64::from(rh);
                (actual - target).abs() / target <= 0.02
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateExpr {
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl DateExpr {
    fn matches(self, ts: i64) -> bool {
        self.start.is_none_or(|s| ts >= s) && self.end.is_none_or(|e| ts <= e)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NsfwQuery {
    True,
    False,
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KindQuery {
    Image,
    Video,
    Book,
}

impl KindQuery {
    fn matches(self, kind: u8) -> bool {
        match self {
            Self::Image => kind == 0,
            Self::Video => kind == 1,
            Self::Book => kind == 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldClause {
    Prompt(Vec<String>),
    Negative(Vec<String>),
    Steps(Vec<IntExpr>),
    Cfg(Vec<FloatExpr>),
    Sampler(Vec<String>),
    Seed(Vec<SeedExpr>),
    Model(Vec<String>),
    ModelHash(Vec<String>),
    Size(Vec<SizeExpr>),
    Kind(Vec<KindQuery>),
    Rating { unrated: bool, exprs: Vec<IntExpr> },
    Favorite(bool),
    Nsfw(NsfwQuery),
    NoMetadata(bool),
    Date(DateExpr),
    Path(Vec<String>),
    Folder(Vec<String>),
    Tag(Vec<String>),
    Aesthetic { none: bool, exprs: Vec<FloatExpr> },
    Hypernet(Vec<String>),
    HypernetStr(Vec<FloatExpr>),
    Tool(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clause {
    pub negated: bool,
    pub field: FieldClause,
}

impl Clause {
    pub fn matches(&self, item: &ItemView<'_>) -> bool {
        let hit = self.field.matches(item);
        if self.negated { !hit } else { hit }
    }

    pub fn allows_nsfw(&self) -> bool {
        matches!(
            (&self.field, self.negated),
            (FieldClause::Nsfw(NsfwQuery::True | NsfwQuery::Any), false) | (FieldClause::Nsfw(NsfwQuery::False), true)
        )
    }

    pub fn uses_model_clause(&self) -> bool {
        matches!(self.field, FieldClause::Model(_) | FieldClause::ModelHash(_))
    }
}

impl FieldClause {
    fn matches(&self, item: &ItemView<'_>) -> bool {
        match self {
            Self::Prompt(terms) => {
                let raw = item.meta.map_or("", |m| m.prompt_fold.as_ref());
                terms.iter().any(|t| raw.contains(t.as_str()) || item.prompt_fold.contains(t.as_str()))
            }
            Self::Negative(terms) => {
                let Some(neg) = item.meta.map(|m| m.negative_fold.as_ref()).filter(|s| !s.is_empty()) else {
                    return false;
                };
                terms.iter().any(|t| neg.contains(t.as_str()))
            }
            Self::Steps(exprs) => {
                let Some(v) = item.meta.and_then(|m| m.steps) else { return false };
                exprs.iter().any(|e| e.matches(v))
            }
            Self::Cfg(exprs) => {
                let Some(v) = item.meta.and_then(|m| m.cfg_scale) else { return false };
                exprs.iter().any(|e| e.matches(v))
            }
            Self::Sampler(pats) => {
                let Some(s) = item.meta.and_then(|m| m.sampler.as_deref()) else { return false };
                pats.iter().any(|p| text_match(p, s))
            }
            Self::Seed(exprs) => {
                let Some(v) = item.meta.and_then(|m| m.seed) else { return false };
                exprs.iter().any(|e| e.matches(v))
            }
            Self::Model(pats) => {
                let Some(m) = item.meta else { return false };
                pats.iter().any(|p| {
                    m.model.as_deref().is_some_and(|name| text_match(p, name))
                        || m.model_hash.as_deref().is_some_and(|h| text_match(p, h))
                        || item.model_aliases.iter().any(|a| text_match(p, a))
                })
            }
            Self::ModelHash(pats) => {
                let Some(m) = item.meta else { return false };
                pats.iter().any(|p| {
                    m.model_hash.as_deref().is_some_and(|h| text_match(p, h))
                        || item.model_aliases.iter().any(|a| text_match(p, a))
                })
            }
            Self::Size(exprs) => exprs.iter().any(|e| e.matches(item.shape)),
            Self::Kind(kinds) => kinds.iter().any(|k| k.matches(item.kind)),
            Self::Rating { unrated, exprs } => {
                if *unrated && item.rating == 0 {
                    return true;
                }
                let r = i64::from(item.rating);
                exprs.iter().any(|e| e.matches(r))
            }
            Self::Favorite(want) => item.favorite == *want,
            Self::Nsfw(q) => match q {
                NsfwQuery::True => item.nsfw,
                NsfwQuery::False => !item.nsfw,
                NsfwQuery::Any => true,
            },
            Self::NoMetadata(want) => {
                let is_none = item.meta.is_none_or(|m| m.no_metadata);
                is_none == *want
            }
            Self::Date(expr) => expr.matches(item.timestamp),
            Self::Path(pats) => pats.iter().any(|p| text_match(p, item.full_path) || text_match(p, item.rel_key)),
            Self::Folder(pats) => pats.iter().any(|p| text_match(p, item.folder)),
            Self::Tag(pats) => pats.iter().any(|p| item.tags.iter().any(|t| text_match(p, t))),
            Self::Aesthetic { none, exprs } => {
                let val = item.meta.and_then(|m| m.aesthetic);
                if *none && val.is_none() {
                    return true;
                }
                val.is_some_and(|v| exprs.iter().any(|e| e.matches(v)))
            }
            Self::Hypernet(pats) => {
                let Some(h) = item.meta.and_then(|m| m.hypernet.as_deref()) else { return false };
                pats.iter().any(|p| text_match(p, h))
            }
            Self::HypernetStr(exprs) => {
                let Some(v) = item.meta.and_then(|m| m.hypernet_str) else { return false };
                exprs.iter().any(|e| e.matches(v))
            }
            Self::Tool(pats) => {
                let Some(m) = item.meta.filter(|m| !m.tool.is_empty()) else { return false };
                pats.iter().any(|p| text_match(p, &m.tool))
            }
        }
    }
}

/// Case-insensitive substring match, switching to `*`/`?` glob matching when
/// `pattern` contains either wildcard character.
pub fn text_match(pattern: &str, text: &str) -> bool {
    if pattern.contains(['*', '?']) {
        wildcard_match(pattern, text)
    } else {
        text.to_lowercase().contains(&pattern.to_lowercase())
    }
}

/// Iterative case-insensitive wildcard matcher supporting `*` and `?`.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_at = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_at = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_at += 1;
            ti = match_at;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ---- Parsing helpers ----

fn split_op(s: &str) -> (CmpOp, &str) {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix("<=") {
        (CmpOp::Le, rest.trim())
    } else if let Some(rest) = s.strip_prefix(">=") {
        (CmpOp::Ge, rest.trim())
    } else if let Some(rest) = s.strip_prefix("<>").or_else(|| s.strip_prefix("!=")) {
        (CmpOp::Ne, rest.trim())
    } else if let Some(rest) = s.strip_prefix('<') {
        (CmpOp::Lt, rest.trim())
    } else if let Some(rest) = s.strip_prefix('>') {
        (CmpOp::Gt, rest.trim())
    } else if let Some(rest) = s.strip_prefix('=') {
        (CmpOp::Eq, rest.trim())
    } else {
        (CmpOp::Eq, s)
    }
}

fn split_range(s: &str) -> Option<(&str, &str)> {
    if let Some((a, b)) = s.split_once("..") {
        return Some((a.trim(), b.trim()));
    }
    if s.starts_with('-') {
        return None;
    }
    let (a, b) = s.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    (!a.is_empty() && !b.is_empty()).then_some((a, b))
}

fn parse_int_list(raw: &str) -> Vec<IntExpr> {
    raw.split('|')
        .filter_map(|part| {
            let p = part.trim();
            if p.is_empty() {
                return None;
            }
            if !p.starts_with(['<', '>', '=', '!'])
                && let Some((a, b)) = split_range(p)
                && let (Ok(lo), Ok(hi)) = (a.parse::<i64>(), b.parse::<i64>())
            {
                return Some(IntExpr::Range(lo, hi));
            }
            let (op, num) = split_op(p);
            num.parse::<i64>().ok().map(|v| IntExpr::Op(op, v))
        })
        .collect()
}

fn parse_float_list(raw: &str) -> Vec<FloatExpr> {
    raw.split('|')
        .filter_map(|part| {
            let p = part.trim();
            if p.is_empty() {
                return None;
            }
            if !p.starts_with(['<', '>', '=', '!'])
                && let Some((a, b)) = split_range(p)
                && let (Ok(lo), Ok(hi)) = (a.parse::<f64>(), b.parse::<f64>())
            {
                return Some(FloatExpr::Range(lo, hi));
            }
            let (op, num) = split_op(p);
            num.parse::<f64>().ok().map(|v| FloatExpr::Op(op, v))
        })
        .collect()
}

fn parse_seed_list(raw: &str) -> Vec<SeedExpr> {
    raw.split('|')
        .filter_map(|part| {
            let p = part.trim();
            if p.is_empty() {
                return None;
            }
            if p.contains(['*', '?']) {
                return Some(SeedExpr::Pattern(p.to_string()));
            }
            if let Some((a, b)) = split_range(p)
                && let (Ok(lo), Ok(hi)) = (a.parse::<i64>(), b.parse::<i64>())
            {
                return Some(SeedExpr::Range(lo, hi));
            }
            p.parse::<i64>().ok().map(SeedExpr::Exact)
        })
        .collect()
}

fn parse_size_list(raw: &str) -> Vec<SizeExpr> {
    raw.split('|')
        .filter_map(|part| {
            let p = part.trim().to_lowercase();
            match p.as_str() {
                "portrait" => Some(SizeExpr::Portrait),
                "landscape" => Some(SizeExpr::Landscape),
                "square" => Some(SizeExpr::Square),
                _ => {
                    if let Some((a, b)) = p.split_once('x') {
                        let w = match a.trim() {
                            "?" | "*" | "" => None,
                            s => Some(s.parse::<u32>().ok()?),
                        };
                        let h = match b.trim() {
                            "?" | "*" | "" => None,
                            s => Some(s.parse::<u32>().ok()?),
                        };
                        (w.is_some() || h.is_some()).then_some(SizeExpr::Dims(w, h))
                    } else if let Some((a, b)) = p.split_once(':') {
                        let (rw, rh) = (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?);
                        (rw > 0 && rh > 0).then_some(SizeExpr::Ratio(rw, rh))
                    } else {
                        None
                    }
                }
            }
        })
        .collect()
}

fn parse_str_list(raw: &str) -> Vec<String> {
    raw.split('|').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn parse_fold_list(raw: &str) -> Vec<String> {
    raw.split('|').map(|s| super::fold(s.trim())).filter(|s| !s.is_empty()).collect()
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_lowercase().as_str() {
        "" | "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn now_days() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_secs() / 86_400) as i64)
}

fn parse_day(s: &str) -> Option<i64> {
    let low = s.trim().to_lowercase();
    if low == "today" {
        return Some(now_days());
    }
    if low == "yesterday" {
        return Some(now_days() - 1);
    }
    if let Some(n) = low.strip_suffix('d')
        && let Ok(days) = n.parse::<i64>()
    {
        return Some(now_days() - days);
    }
    let mut parts = low.split(['-', '/']);
    let (a, b, c) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (a, b, c) = (a.parse::<i64>().ok()?, b.parse::<i64>().ok()?, c.parse::<i64>().ok()?);
    if a >= 1000 { days_from_civil(a, b, c) } else { days_from_civil(c, a, b) }
}

fn parse_date_expr(raw: &str) -> Option<DateExpr> {
    let s = raw.trim();
    if let Some((a, b)) = s.split_once("..") {
        let start = if a.trim().is_empty() { None } else { Some(parse_day(a)? * 86_400) };
        let end = if b.trim().is_empty() { None } else { Some(parse_day(b)? * 86_400 + 86_399) };
        return (start.is_some() || end.is_some()).then_some(DateExpr { start, end });
    }
    let (op, rest) = split_op(s);
    let day = parse_day(rest)?;
    let day_start = day * 86_400;
    let day_end = day_start + 86_399;
    match op {
        CmpOp::Eq => Some(DateExpr { start: Some(day_start), end: Some(day_end) }),
        CmpOp::Ge => Some(DateExpr { start: Some(day_start), end: None }),
        CmpOp::Gt => Some(DateExpr { start: Some(day_end + 1), end: None }),
        CmpOp::Le => Some(DateExpr { start: None, end: Some(day_end) }),
        CmpOp::Lt => Some(DateExpr { start: None, end: Some(day_start - 1) }),
        CmpOp::Ne => None,
    }
}

/// Parses `key:value` into a structured `Clause`. Returns `None` if `key` is
/// not a recognized structured field (so it falls back to plain text search).
pub(super) fn parse_clause(negated: bool, key: &str, value: &str) -> Option<Clause> {
    let key = key.to_lowercase();
    let field = match key.as_str() {
        "prompt" | "p" => {
            let v = parse_fold_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Prompt(v)
        }
        "neg" | "negative" | "negative_prompt" => {
            let v = parse_fold_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Negative(v)
        }
        "steps" => {
            let v = parse_int_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Steps(v)
        }
        "cfg" | "cfg_scale" => {
            let v = parse_float_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Cfg(v)
        }
        "sampler" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Sampler(v)
        }
        "seed" => {
            let v = parse_seed_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Seed(v)
        }
        "model" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Model(v)
        }
        "model_hash" | "hash" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::ModelHash(v)
        }
        "size" => {
            let v = parse_size_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Size(v)
        }
        "type" | "kind" => {
            let kinds: Vec<KindQuery> = value
                .split('|')
                .filter_map(|p| match p.trim().to_lowercase().as_str() {
                    "image" | "img" | "photo" | "photos" => Some(KindQuery::Image),
                    "video" | "vid" | "videos" => Some(KindQuery::Video),
                    "book" | "comic" | "books" => Some(KindQuery::Book),
                    _ => None,
                })
                .collect();
            if kinds.is_empty() {
                return None;
            }
            FieldClause::Kind(kinds)
        }
        "rating" | "stars" => {
            let mut unrated = false;
            let mut exprs = Vec::new();
            for p in value.split('|') {
                let pt = p.trim();
                if pt.eq_ignore_ascii_case("none") || pt.eq_ignore_ascii_case("unrated") {
                    unrated = true;
                } else {
                    exprs.extend(parse_int_list(pt));
                }
            }
            if !unrated && exprs.is_empty() {
                return None;
            }
            FieldClause::Rating { unrated, exprs }
        }
        "favorite" | "fav" | "fave" => FieldClause::Favorite(parse_bool(value)?),
        "nsfw" => {
            let q = if value.trim().eq_ignore_ascii_case("any") {
                NsfwQuery::Any
            } else if parse_bool(value)? {
                NsfwQuery::True
            } else {
                NsfwQuery::False
            };
            FieldClause::Nsfw(q)
        }
        "nometa" | "nometadata" => FieldClause::NoMetadata(parse_bool(value)?),
        "date" => FieldClause::Date(parse_date_expr(value)?),
        "path" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Path(v)
        }
        "folder" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Folder(v)
        }
        "tag" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Tag(v)
        }
        "aesthetic_score" | "aesthetic" => {
            let mut none = false;
            let mut exprs = Vec::new();
            for p in value.split('|') {
                let pt = p.trim();
                if pt.eq_ignore_ascii_case("none") {
                    none = true;
                } else {
                    exprs.extend(parse_float_list(pt));
                }
            }
            if !none && exprs.is_empty() {
                return None;
            }
            FieldClause::Aesthetic { none, exprs }
        }
        "hypernet" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Hypernet(v)
        }
        "hypernet_str" | "hypernet_strength" => {
            let v = parse_float_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::HypernetStr(v)
        }
        "tool" => {
            let v = parse_str_list(value);
            if v.is_empty() {
                return None;
            }
            FieldClause::Tool(v)
        }
        _ => return None,
    };
    Some(Clause { negated, field })
}

/// Splits `text` on whitespace while keeping `"quoted sections"` intact,
/// including `key:"quoted value"` and `-key:"quoted value"`.
pub(super) fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in text.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

// ---- ComfyUI node filters ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NodeOp {
    #[default]
    And,
    Or,
    Not,
}

impl NodeOp {
    pub fn next(self) -> Self {
        match self {
            Self::And => Self::Or,
            Self::Or => Self::Not,
            Self::Not => Self::And,
        }
    }

    pub fn sql(self) -> &'static str {
        match self {
            Self::And => "INTERSECT",
            Self::Or => "UNION",
            Self::Not => "EXCEPT",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::And => "AND",
            Self::Or => "OR",
            Self::Not => "NOT",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NodeCmp {
    #[default]
    Contains,
    StartsWith,
    EndsWith,
    Equals,
}

impl NodeCmp {
    pub fn next(self) -> Self {
        match self {
            Self::Contains => Self::StartsWith,
            Self::StartsWith => Self::EndsWith,
            Self::EndsWith => Self::Equals,
            Self::Equals => Self::Contains,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeRule {
    pub active: bool,
    pub op: NodeOp,
    pub node: String,
    pub property: String,
    pub cmp: NodeCmp,
    pub value: String,
}

impl Default for NodeRule {
    fn default() -> Self {
        Self {
            active: true,
            op: NodeOp::And,
            node: String::new(),
            property: String::new(),
            cmp: NodeCmp::Contains,
            value: String::new(),
        }
    }
}

impl NodeRule {
    pub fn is_effective(&self) -> bool {
        self.active
            && (!self.node.trim().is_empty() || !self.property.trim().is_empty() || !self.value.trim().is_empty())
    }

    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.op == NodeOp::Not {
            parts.push("NOT".to_string());
        } else if self.op == NodeOp::Or {
            parts.push("OR".to_string());
        }
        let target = match (self.node.trim(), self.property.trim()) {
            ("", "") => "*".to_string(),
            (n, "") => n.to_string(),
            ("", p) => format!(".{p}"),
            (n, p) => format!("{n}.{p}"),
        };
        if self.value.trim().is_empty() {
            parts.push(target);
        } else {
            let op = match self.cmp {
                NodeCmp::Contains => "~",
                NodeCmp::StartsWith => "^=",
                NodeCmp::EndsWith => "$=",
                NodeCmp::Equals => "=",
            };
            parts.push(format!("{target}{op}{}", self.value.trim()));
        }
        parts.join(" ")
    }
}

// ---- Detailed Filter Dialog Model ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterChip {
    Prompt,
    PromptEx,
    Negative,
    NegativeEx,
    Steps,
    Cfg,
    Sampler,
    Seed,
    Model,
    ModelHash,
    Size,
    Rating,
    Aesthetic,
    Hypernet,
    Date,
    Path,
    Folder,
    Favorite,
    Nsfw,
    NoMetadata,
    NodeRule(usize),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchFilter {
    pub prompt: String,
    pub prompt_ex: String,
    pub negative: String,
    pub negative_ex: String,
    pub steps: String,
    pub cfg: String,
    pub sampler: String,
    pub seed: String,
    pub model: String,
    pub model_hash: String,
    pub size: String,
    pub rating: String,
    pub aesthetic: String,
    pub hypernet: String,
    pub date: String,
    pub path: String,
    pub folder: String,
    pub favorite: Option<bool>,
    pub nsfw: Option<bool>,
    pub no_metadata: Option<bool>,
    pub node_rules: Vec<NodeRule>,
}

impl SearchFilter {
    pub fn has_node_rules(&self) -> bool {
        self.node_rules.iter().any(NodeRule::is_effective)
    }

    pub fn is_empty(&self) -> bool {
        [
            &self.prompt,
            &self.prompt_ex,
            &self.negative,
            &self.negative_ex,
            &self.steps,
            &self.cfg,
            &self.sampler,
            &self.seed,
            &self.model,
            &self.model_hash,
            &self.size,
            &self.rating,
            &self.aesthetic,
            &self.hypernet,
            &self.date,
            &self.path,
            &self.folder,
        ]
        .iter()
        .all(|s| s.trim().is_empty())
            && self.favorite.is_none()
            && self.nsfw.is_none()
            && self.no_metadata.is_none()
            && !self.has_node_rules()
    }

    pub fn allows_nsfw(&self) -> bool {
        self.nsfw == Some(true)
    }

    pub fn to_clauses(&self) -> Vec<Clause> {
        let mut out = Vec::new();
        let push_field = |out: &mut Vec<Clause>, neg: bool, key: &str, val: &str| {
            let trimmed = val.trim();
            if !trimmed.is_empty()
                && let Some(c) = parse_clause(neg, key, trimmed)
            {
                out.push(c);
            }
        };
        push_field(&mut out, false, "prompt", &self.prompt);
        push_field(&mut out, true, "prompt", &self.prompt_ex);
        push_field(&mut out, false, "neg", &self.negative);
        push_field(&mut out, true, "neg", &self.negative_ex);
        push_field(&mut out, false, "steps", &self.steps);
        push_field(&mut out, false, "cfg", &self.cfg);
        push_field(&mut out, false, "sampler", &self.sampler);
        push_field(&mut out, false, "seed", &self.seed);
        push_field(&mut out, false, "model", &self.model);
        push_field(&mut out, false, "model_hash", &self.model_hash);
        push_field(&mut out, false, "size", &self.size);
        push_field(&mut out, false, "rating", &self.rating);
        push_field(&mut out, false, "aesthetic", &self.aesthetic);
        push_field(&mut out, false, "hypernet", &self.hypernet);
        push_field(&mut out, false, "date", &self.date);
        push_field(&mut out, false, "path", &self.path);
        push_field(&mut out, false, "folder", &self.folder);
        if let Some(fav) = self.favorite {
            out.push(Clause { negated: false, field: FieldClause::Favorite(fav) });
        }
        if let Some(nsfw) = self.nsfw {
            out.push(Clause {
                negated: false,
                field: FieldClause::Nsfw(if nsfw { NsfwQuery::True } else { NsfwQuery::False }),
            });
        }
        if let Some(nm) = self.no_metadata {
            out.push(Clause { negated: false, field: FieldClause::NoMetadata(nm) });
        }
        out
    }

    pub fn active_chips(&self) -> Vec<(FilterChip, String)> {
        let mut out = Vec::new();
        let mut add = |chip: FilterChip, prefix: &str, val: &str| {
            let v = val.trim();
            if !v.is_empty() {
                out.push((chip, format!("{prefix}:{v}")));
            }
        };
        add(FilterChip::Prompt, "prompt", &self.prompt);
        add(FilterChip::PromptEx, "-prompt", &self.prompt_ex);
        add(FilterChip::Negative, "neg", &self.negative);
        add(FilterChip::NegativeEx, "-neg", &self.negative_ex);
        add(FilterChip::Steps, "steps", &self.steps);
        add(FilterChip::Cfg, "cfg", &self.cfg);
        add(FilterChip::Sampler, "sampler", &self.sampler);
        add(FilterChip::Seed, "seed", &self.seed);
        add(FilterChip::Model, "model", &self.model);
        add(FilterChip::ModelHash, "model_hash", &self.model_hash);
        add(FilterChip::Size, "size", &self.size);
        add(FilterChip::Rating, "rating", &self.rating);
        add(FilterChip::Aesthetic, "aesthetic", &self.aesthetic);
        add(FilterChip::Hypernet, "hypernet", &self.hypernet);
        add(FilterChip::Date, "date", &self.date);
        add(FilterChip::Path, "path", &self.path);
        add(FilterChip::Folder, "folder", &self.folder);
        if let Some(v) = self.favorite {
            out.push((FilterChip::Favorite, format!("favorite:{v}")));
        }
        if let Some(v) = self.nsfw {
            out.push((FilterChip::Nsfw, format!("nsfw:{v}")));
        }
        if let Some(v) = self.no_metadata {
            out.push((FilterChip::NoMetadata, format!("nometa:{v}")));
        }
        for (i, rule) in self.node_rules.iter().enumerate() {
            if rule.is_effective() {
                out.push((FilterChip::NodeRule(i), rule.label()));
            }
        }
        out
    }

    pub fn remove_chip(&mut self, chip: FilterChip) {
        match chip {
            FilterChip::Prompt => self.prompt.clear(),
            FilterChip::PromptEx => self.prompt_ex.clear(),
            FilterChip::Negative => self.negative.clear(),
            FilterChip::NegativeEx => self.negative_ex.clear(),
            FilterChip::Steps => self.steps.clear(),
            FilterChip::Cfg => self.cfg.clear(),
            FilterChip::Sampler => self.sampler.clear(),
            FilterChip::Seed => self.seed.clear(),
            FilterChip::Model => self.model.clear(),
            FilterChip::ModelHash => self.model_hash.clear(),
            FilterChip::Size => self.size.clear(),
            FilterChip::Rating => self.rating.clear(),
            FilterChip::Aesthetic => self.aesthetic.clear(),
            FilterChip::Hypernet => self.hypernet.clear(),
            FilterChip::Date => self.date.clear(),
            FilterChip::Path => self.path.clear(),
            FilterChip::Folder => self.folder.clear(),
            FilterChip::Favorite => self.favorite = None,
            FilterChip::Nsfw => self.nsfw = None,
            FilterChip::NoMetadata => self.no_metadata = None,
            FilterChip::NodeRule(idx) => {
                if idx < self.node_rules.len() {
                    self.node_rules.remove(idx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::Query;

    fn sample_meta() -> ItemMeta {
        ItemMeta {
            tool: "ComfyUI".into(),
            prompt_fold: crate::query::fold("a red fox in snow").into(),
            negative_fold: crate::query::fold("watermark, blurry").into(),
            steps: Some(28),
            sampler: Some("DPM++ 2M Karras".into()),
            cfg_scale: Some(7.5),
            seed: Some(123456),
            model: Some("sdxl_base.safetensors".into()),
            model_hash: Some("abcdef1234".into()),
            aesthetic: Some(6.8),
            hypernet: Some("anime_style".into()),
            hypernet_str: Some(0.6),
            no_metadata: false,
        }
    }

    fn view<'a>(meta: Option<&'a ItemMeta>, tags: &'a [&'a str]) -> ItemView<'a> {
        ItemView {
            rel_key: "trip/fox01.png\n.png",
            full_path: "/pics/trip/fox01.png",
            folder: "/pics/trip",
            kind: 0,
            timestamp: days_from_civil(2026, 6, 15).unwrap() * 86_400 + 3600,
            shape: Some((1280, 720)),
            rating: 4,
            favorite: true,
            nsfw: true,
            tags,
            model_aliases: &[],
            prompt_fold: "",
            meta,
        }
    }

    #[test]
    fn wildcard_matching_is_case_insensitive() {
        assert!(wildcard_match("dpm*", "DPM++ 2M Karras"));
        assert!(wildcard_match("12?456", "123456"));
        assert!(!wildcard_match("euler*", "DPM++ 2M"));
        assert!(wildcard_match("*karras", "DPM++ 2M Karras"));
    }

    #[test]
    fn structured_clauses_match_every_supported_field_and_exclusion() {
        let meta = sample_meta();
        let tags = ["fox", "winter"];
        let v = view(Some(&meta), &tags);

        let must_match = [
            "steps:28",
            "steps:>=25",
            "steps:20..30",
            "steps:10|28",
            "cfg:7.5",
            "cfg:>7",
            "cfg:6..8",
            "sampler:\"DPM++ 2M Karras\"",
            "sampler:euler|dpm*",
            "seed:123456",
            "seed:100000-200000",
            "seed:123*",
            "model:sdxl",
            "model:abcdef",
            "model_hash:abcd*",
            "size:1280x720",
            "size:1280x?",
            "size:landscape",
            "size:16:9",
            "type:image",
            "rating:>=4",
            "rating:3..5",
            "favorite:true",
            "nsfw:true",
            "nsfw:any",
            "nometa:false",
            "date:2026-06-15",
            "date:2026-06-01..2026-06-30",
            "path:trip/fox",
            "folder:trip",
            "tag:fox",
            "aesthetic_score:>=6.5",
            "hypernet:anime*",
            "hypernet_strength:>=0.5",
            "tool:comfy",
            "prompt:\"red fox\"",
            "neg:blurry",
            "-neg:cat",
            "-tag:summer",
            "-sampler:euler*",
        ];
        for text in must_match {
            let q = Query::new(text);
            assert!(!q.clauses().is_empty(), "expected clause for {text}");
            assert!(q.clauses().iter().all(|c| c.matches(&v)), "expected match for {text}");
        }

        let must_reject = [
            "steps:<20",
            "steps:<>28",
            "cfg:>=9",
            "sampler:euler",
            "seed:999",
            "model:flux",
            "size:portrait",
            "size:square",
            "type:video",
            "rating:5",
            "rating:none",
            "favorite:false",
            "nsfw:false",
            "nometa:true",
            "date:2026-07-01",
            "tag:cat",
            "aesthetic_score:>7",
            "-neg:watermark",
            "-tag:fox",
            "-model:sdxl",
        ];
        for text in must_reject {
            let q = Query::new(text);
            assert!(!q.clauses().is_empty(), "expected clause for {text}");
            assert!(!q.clauses().iter().all(|c| c.matches(&v)), "expected reject for {text}");
        }

        // Unknown field key stays as plain text word, not a clause.
        assert!(Query::new("12:30").clauses().is_empty());
        assert!(Query::new("foo:bar").clauses().is_empty());

        // nsfw override detection.
        assert!(Query::new("nsfw:true").allows_nsfw());
        assert!(Query::new("nsfw:any").allows_nsfw());
        assert!(Query::new("-nsfw:false").allows_nsfw());
        assert!(!Query::new("nsfw:false").allows_nsfw());
        assert!(!Query::new("steps:20").allows_nsfw());
    }

    #[test]
    fn search_filter_builds_clauses_chips_and_removes_them() {
        let mut f = SearchFilter {
            prompt: "fox".into(),
            negative_ex: "watermark".into(),
            steps: ">=20".into(),
            nsfw: Some(true),
            node_rules: vec![NodeRule {
                active: true,
                op: NodeOp::Not,
                node: "LoraLoader".into(),
                property: "lora_name".into(),
                cmp: NodeCmp::Contains,
                value: "bad".into(),
            }],
            ..Default::default()
        };
        assert!(!f.is_empty());
        assert!(f.has_node_rules());
        assert!(f.allows_nsfw());
        assert_eq!(f.to_clauses().len(), 4);
        let chips = f.active_chips();
        assert_eq!(chips.len(), 5);
        f.remove_chip(FilterChip::NodeRule(0));
        assert!(!f.has_node_rules());
        f.remove_chip(FilterChip::NegativeEx);
        assert!(f.negative_ex.is_empty());
    }
}
