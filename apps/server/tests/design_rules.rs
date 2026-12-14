//! Design-system checks from "Testing and quality": no inline styles or scripts in
//! templates; no colours, sizes or classes outside the tokens and components; no missing
//! or unused Dutch texts.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use i18n::Translator;
use server::icons::ALLERGEN_ICONS;
use server::pages::error_messages;

/// Fluent ids that no code names literally. `allergen-`: `Layout::allergen` builds
/// `allergen-{code}`; checked against design/icons.toml below.
const DYNAMIC_PREFIXES: [&str; 1] = ["allergen-"];
/// Messages kept for the checkout slice (F4); the i18n tests use them already.
const RESERVED: [&str; 3] = ["order-thanks", "order-deadline", "pickup-moment"];

/// Unitless numbers and percentages that are not sizes.
const ALLOWED_NUMBERS: [&str; 5] = ["0", "1", "50%", "100%", "-100%"];

/// The CSS named colours (CSS Color 4). `currentColor` and `transparent` are allowed.
const NAMED_COLOURS: &[&str] = &[
    "aliceblue",
    "antiquewhite",
    "aqua",
    "aquamarine",
    "azure",
    "beige",
    "bisque",
    "black",
    "blanchedalmond",
    "blue",
    "blueviolet",
    "brown",
    "burlywood",
    "cadetblue",
    "chartreuse",
    "chocolate",
    "coral",
    "cornflowerblue",
    "cornsilk",
    "crimson",
    "cyan",
    "darkblue",
    "darkcyan",
    "darkgoldenrod",
    "darkgray",
    "darkgreen",
    "darkgrey",
    "darkkhaki",
    "darkmagenta",
    "darkolivegreen",
    "darkorange",
    "darkorchid",
    "darkred",
    "darksalmon",
    "darkseagreen",
    "darkslateblue",
    "darkslategray",
    "darkslategrey",
    "darkturquoise",
    "darkviolet",
    "deeppink",
    "deepskyblue",
    "dimgray",
    "dimgrey",
    "dodgerblue",
    "firebrick",
    "floralwhite",
    "forestgreen",
    "fuchsia",
    "gainsboro",
    "ghostwhite",
    "gold",
    "goldenrod",
    "gray",
    "green",
    "greenyellow",
    "grey",
    "honeydew",
    "hotpink",
    "indianred",
    "indigo",
    "ivory",
    "khaki",
    "lavender",
    "lavenderblush",
    "lawngreen",
    "lemonchiffon",
    "lightblue",
    "lightcoral",
    "lightcyan",
    "lightgoldenrodyellow",
    "lightgray",
    "lightgreen",
    "lightgrey",
    "lightpink",
    "lightsalmon",
    "lightseagreen",
    "lightskyblue",
    "lightslategray",
    "lightslategrey",
    "lightsteelblue",
    "lightyellow",
    "lime",
    "limegreen",
    "linen",
    "magenta",
    "maroon",
    "mediumaquamarine",
    "mediumblue",
    "mediumorchid",
    "mediumpurple",
    "mediumseagreen",
    "mediumslateblue",
    "mediumspringgreen",
    "mediumturquoise",
    "mediumvioletred",
    "midnightblue",
    "mintcream",
    "mistyrose",
    "moccasin",
    "navajowhite",
    "navy",
    "oldlace",
    "olive",
    "olivedrab",
    "orange",
    "orangered",
    "orchid",
    "palegoldenrod",
    "palegreen",
    "paleturquoise",
    "palevioletred",
    "papayawhip",
    "peachpuff",
    "peru",
    "pink",
    "plum",
    "powderblue",
    "purple",
    "rebeccapurple",
    "red",
    "rosybrown",
    "royalblue",
    "saddlebrown",
    "salmon",
    "sandybrown",
    "seagreen",
    "seashell",
    "sienna",
    "silver",
    "skyblue",
    "slateblue",
    "slategray",
    "slategrey",
    "snow",
    "springgreen",
    "steelblue",
    "tan",
    "teal",
    "thistle",
    "tomato",
    "turquoise",
    "violet",
    "wheat",
    "white",
    "whitesmoke",
    "yellow",
    "yellowgreen",
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files_under(dir: &Path, ext: &str, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        .map(|entry| entry.expect("entry").path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().expect("name").to_string_lossy();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                files_under(&path, ext, out);
            }
        } else if path.extension().is_some_and(|e| e == ext) {
            let relative = path
                .strip_prefix(repo())
                .unwrap_or(&path)
                .display()
                .to_string();
            out.push((relative, std::fs::read_to_string(&path).expect("read")));
        }
    }
}

fn templates() -> Vec<(String, String)> {
    let mut files = Vec::new();
    files_under(&repo().join("templates"), "html", &mut files);
    assert!(files.len() > 5, "templates not found");
    files
}

fn stylesheets() -> Vec<(String, String)> {
    let mut files = Vec::new();
    files_under(&repo().join("design"), "css", &mut files);
    assert!(files.len() >= 3, "stylesheets not found");
    files
}

/// The `src` directories of every crate and app: code that ships.
fn shipped_rust() -> Vec<(String, String)> {
    let mut files = Vec::new();
    for group in ["apps", "crates"] {
        for entry in std::fs::read_dir(repo().join(group)).expect("dir") {
            let src = entry.expect("entry").path().join("src");
            if src.is_dir() {
                files_under(&src, "rs", &mut files);
            }
        }
    }
    files
}

/// The server names its Fluent ids itself; crates/i18n tests use their own fixtures.
fn server_rust() -> Vec<(String, String)> {
    let mut files = Vec::new();
    files_under(&repo().join("apps/server/src"), "rs", &mut files);
    files
}

fn breakpoints() -> Vec<String> {
    let source = std::fs::read_to_string(repo().join("design/tokens.toml")).expect("read");
    let tokens: toml::Table = toml::from_str(&source).expect("tokens.toml");
    tokens["breakpoint"]
        .as_table()
        .expect("[breakpoint]")
        .values()
        .map(|value| value.as_str().expect("string").to_owned())
        .collect()
}

/// Lowercase, without whitespace around `=`, so `style = "…"` reads as `style="…"`.
fn compact(source: &str) -> String {
    tight(&source.to_ascii_lowercase())
}

/// Blanks out askama tags of the given kinds.
fn without_askama(source: &str, kinds: &[(&str, &str)]) -> String {
    let mut text = source.to_owned();
    for (open, close) in kinds {
        while let Some(start) = text.find(open) {
            let end = text[start..]
                .find(close)
                .map_or(text.len(), |end| start + end + close.len());
            text.replace_range(start..end, " ");
        }
    }
    text
}

/// Collapses whitespace and drops it around `=`.
fn tight(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            while chars.peek().is_some_and(|next| next.is_whitespace()) {
                chars.next();
            }
            if chars.peek() == Some(&'=') || out.ends_with('=') {
                continue;
            }
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

fn template_problems(source: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let text = compact(source);
    for (needle, problem) in [
        ("style=", "style attribute"),
        ("<style", "<style> element"),
        ("hx-on", "inline htmx handler"),
        ("javascript:", "javascript: URL"),
        (" class='", "class must use double quotes"),
    ] {
        if text.contains(needle) {
            problems.push(problem.to_owned());
        }
    }
    let dense: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    for (needle, problem) in [
        ("|safe", "|safe filter"),
        ("filtersafe", "safe filter block"),
        ("escape(\"none\")", "escaping turned off"),
        ("filtere(\"none\")", "escaping turned off"),
        ("|e(\"none\")", "escaping turned off"),
    ] {
        if dense.contains(needle) {
            problems.push(problem.to_owned());
        }
    }
    for (at, _) in text.match_indices(" class=") {
        if !text[at + " class=".len()..].starts_with(['"', '\'']) {
            problems.push("unquoted class".to_owned());
        }
    }
    for tag in text.split("<script").skip(1) {
        let open = tag.split('>').next().unwrap_or_default();
        if !open.contains(" src=") {
            problems.push("inline <script>".to_owned());
        }
    }
    let markup = compact(&without_askama(
        source,
        &[("{#", "#}"), ("{%", "%}"), ("{{", "}}")],
    ));
    for word in markup.split(|c: char| c.is_whitespace() || c == '<' || c == '"' || c == '\'') {
        let handler = word.starts_with("on")
            && word
                .find('=')
                .is_some_and(|eq| eq > 2 && word[2..eq].chars().all(|c| c.is_ascii_alphabetic()));
        if handler {
            problems.push(format!("inline event handler {word}"));
        }
    }
    problems
}

/// What stylesheets may refer to: the breakpoint values and the token variables.
struct Tokens {
    breakpoints: Vec<String>,
    variables: BTreeSet<String>,
}

fn tokens() -> Tokens {
    let variables = server::assets::TOKENS_CSS
        .lines()
        .filter_map(|line| line.trim().split_once(':'))
        .map(|(name, _)| name.to_owned())
        .filter(|name| name.starts_with("--"))
        .collect();
    Tokens {
        breakpoints: breakpoints(),
        variables,
    }
}

/// Splits CSS into `(selector or at-rule, declarations)`, without comments. Statements
/// outside any rule land under the selector `""`.
fn css_rules(css: &str) -> Vec<(String, Vec<String>)> {
    let mut text = String::new();
    for (index, part) in css.split("/*").enumerate() {
        if index == 0 {
            text.push_str(part);
        } else if let Some((_, rest)) = part.split_once("*/") {
            text.push_str(rest);
        }
    }
    let mut rules: Vec<(String, Vec<String>)> = vec![(String::new(), Vec::new())];
    let mut current = String::new();
    let mut open: Vec<usize> = Vec::new();
    for c in text.chars() {
        match c {
            '{' => {
                rules.push((current.trim().to_owned(), Vec::new()));
                open.push(rules.len() - 1);
                current.clear();
            }
            ';' | '}' => {
                let declaration = current.trim().to_owned();
                if !declaration.is_empty() {
                    rules[open.last().copied().unwrap_or(0)].1.push(declaration);
                }
                current.clear();
                if c == '}' {
                    open.pop();
                }
            }
            c => current.push(c),
        }
    }
    let rest = current.trim().to_owned();
    if !rest.is_empty() {
        rules[0].1.push(rest);
    }
    rules
}

/// Replaces each `var(--name)` with a space. A name that is not a token, or a fallback
/// value, is a problem.
fn strip_vars(declaration: &str, value: &str, tokens: &Tokens) -> (String, Vec<String>) {
    let mut problems = Vec::new();
    let mut rest = value.to_owned();
    while let Some(start) = rest.find("var(") {
        let end = rest[start..]
            .find(')')
            .map_or(rest.len() - 1, |end| start + end);
        let inner = rest[start + 4..end].trim();
        if inner.contains(',') || inner.contains('(') {
            problems.push(format!("var() with a fallback: {declaration}"));
        } else if !tokens.variables.contains(inner) {
            problems.push(format!("{inner} is not a token: {declaration}"));
        }
        rest.replace_range(start..=end, " ");
    }
    (rest, problems)
}

/// CSS system colours (CSS Color 4) and absolute or relative size keywords.
const KEYWORDS: &[&str] = &[
    "accentcolor",
    "accentcolortext",
    "activetext",
    "buttonborder",
    "buttonface",
    "buttontext",
    "canvas",
    "canvastext",
    "field",
    "fieldtext",
    "graytext",
    "highlight",
    "highlighttext",
    "linktext",
    "mark",
    "marktext",
    "selecteditem",
    "selecteditemtext",
    "visitedtext",
    "xx-small",
    "x-small",
    "small",
    "medium",
    "large",
    "x-large",
    "xx-large",
    "xxx-large",
    "smaller",
    "larger",
    "thin",
    "thick",
];

fn value_problems(
    declaration: &str,
    property: &str,
    value: &str,
    in_font_face: bool,
    tokens: &Tokens,
) -> Vec<String> {
    let (rest, mut problems) = strip_vars(declaration, value, tokens);
    let rest = rest.to_ascii_lowercase();
    if rest.contains('#') {
        problems.push(format!("literal colour: {declaration}"));
    }
    for function in [
        "rgb",
        "hsl",
        "hwb",
        "lab(",
        "lch(",
        "oklab",
        "oklch",
        "color(",
        "color-mix",
        "light-dark",
    ] {
        if rest.contains(function) {
            problems.push(format!("literal colour: {declaration}"));
        }
    }
    if rest.contains("url(") {
        problems.push(format!("url() outside @font-face: {declaration}"));
    }
    if property == "font-family" && !in_font_face {
        if !rest.trim().is_empty() {
            problems.push(format!("font outside the font tokens: {declaration}"));
        }
    } else if (rest.contains('"') || rest.contains('\'')) && !in_font_face {
        problems.push(format!("text in CSS belongs in Fluent: {declaration}"));
    }
    let weight = property == "font-weight";
    for word in rest.split(|c: char| !(c.is_ascii_alphanumeric() || "%.-".contains(c))) {
        if NAMED_COLOURS.contains(&word) {
            problems.push(format!("named colour {word}: {declaration}"));
        }
        if KEYWORDS.contains(&word) && !(weight && word == "medium") {
            problems.push(format!("keyword {word} outside tokens: {declaration}"));
        }
        if word.chars().any(|c| c.is_ascii_digit()) && !ALLOWED_NUMBERS.contains(&word) {
            problems.push(format!("literal size {word}: {declaration}"));
        }
    }
    problems
}

fn css_problems(css: &str, tokens: &Tokens) -> Vec<String> {
    let mut problems = Vec::new();
    for (selector, declarations) in css_rules(css) {
        if selector.is_empty() {
            problems.extend(
                declarations
                    .iter()
                    .map(|statement| format!("statement outside a rule: {statement}")),
            );
            continue;
        }
        if let Some(query) = selector.strip_prefix("@media") {
            for word in query.split(|c: char| c.is_whitespace() || "():,".contains(c)) {
                let digits = word.chars().any(|c| c.is_ascii_digit());
                if digits && !tokens.breakpoints.iter().any(|b| b == word) {
                    problems.push(format!("{word} in {selector:?} is not a breakpoint token"));
                }
            }
        } else if selector.starts_with('@') && selector != "@font-face" {
            problems.push(format!("unexpected at-rule {selector}"));
        }
        for declaration in declarations {
            let Some((property, value)) = declaration.split_once(':') else {
                problems.push(format!("not a declaration: {declaration}"));
                continue;
            };
            let property = property.trim();
            if property.starts_with("--") {
                problems.push(format!("custom property outside tokens: {declaration}"));
            } else if !(selector == "@font-face" && ["src", "font-weight"].contains(&property)) {
                problems.extend(value_problems(
                    &declaration,
                    property,
                    value,
                    selector == "@font-face",
                    tokens,
                ));
            }
        }
    }
    problems
}

fn css_classes(css: &str) -> BTreeSet<String> {
    let mut classes = BTreeSet::new();
    for (selector, _) in css_rules(css) {
        if selector.starts_with('@') {
            continue;
        }
        for part in selector.split('.').skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !name.is_empty() {
                classes.insert(name);
            }
        }
    }
    classes
}

/// Class names in `class="…"` attributes. Askama `{% %}` tags are dropped, so the literal
/// names in every branch count; a `{{ }}` expression in a class is an error.
fn template_classes(source: &str) -> Result<Vec<String>, String> {
    let text = tight(&without_askama(source, &[("{#", "#}"), ("{%", "%}")]));
    let mut classes = Vec::new();
    for (at, _) in text.match_indices("class=\"") {
        if !text[..at].ends_with(char::is_whitespace) {
            continue;
        }
        let rest = &text[at + "class=\"".len()..];
        let value = rest.split('"').next().unwrap_or_default();
        if value.contains("{{") {
            return Err(format!("class built from an expression: {value}"));
        }
        classes.extend(value.split_whitespace().map(str::to_owned));
    }
    Ok(classes)
}

/// Ids passed literally to `t("…")` or `t_count("…")`, or as the second argument after
/// `state` (the back office helpers `t`, `t_with` and `t_count`).
fn message_ids_used(source: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for call in [
        "t(\"",
        "t_count(\"",
        "t(state, \"",
        "t(&state, \"",
        "t_with(state, \"",
        "t_with(&state, \"",
        "t_count(state, \"",
        "t_count(&state, \"",
    ] {
        for (at, _) in source.match_indices(call) {
            let before = source[..at].chars().next_back();
            if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            if let Some(id) = source[at + call.len()..].split('"').next() {
                ids.push(id.to_owned());
            }
        }
    }
    ids
}

fn string_literals(source: &str) -> BTreeSet<&str> {
    source.split('"').skip(1).step_by(2).collect()
}

#[test]
fn templates_have_no_inline_styles_or_scripts() {
    for (name, source) in templates() {
        let problems = template_problems(&source);
        assert!(problems.is_empty(), "{name}: {problems:?}");
    }
}

#[test]
fn stylesheets_use_only_tokens() {
    let tokens = tokens();
    let mut declarations = 0;
    for (name, css) in stylesheets() {
        declarations += css_rules(&css).iter().map(|(_, d)| d.len()).sum::<usize>();
        let problems = css_problems(&css, &tokens);
        assert!(problems.is_empty(), "{name}:\n{}", problems.join("\n"));
    }
    assert!(declarations > 100, "found only {declarations} declarations");
}

/// Emails take their inline styles from notify's own reading of tokens.toml.
#[test]
fn email_styles_read_the_same_tokens_as_the_stylesheets() {
    let generated: std::collections::BTreeMap<String, String> = server::assets::TOKENS_CSS
        .lines()
        .filter_map(|line| line.trim().strip_suffix(';')?.split_once(": "))
        .filter(|(name, _)| name.starts_with("--"))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    assert!(
        generated.len() > 50,
        "found only {} tokens",
        generated.len()
    );
    assert_eq!(notify::style::token_values().expect("tokens"), generated);
}

#[test]
fn every_class_in_templates_is_defined_in_our_css() {
    let defined: BTreeSet<String> = stylesheets()
        .iter()
        .flat_map(|(_, css)| css_classes(css))
        .collect();
    assert!(defined.contains("button-primary"), "scanner finds classes");
    assert!(defined.contains("icon"), "Icon renders class=\"icon\"");
    for (name, source) in templates() {
        let classes = template_classes(&source).unwrap_or_else(|error| panic!("{name}: {error}"));
        for class in classes {
            assert!(
                defined.contains(&class),
                "{name}: class {class} is not in design/*.css"
            );
        }
    }
}

#[test]
fn every_text_in_templates_and_code_exists_in_fluent() {
    let translator = Translator::dutch().expect("Dutch texts");
    let known = translator.message_ids();
    let mut used: Vec<(String, String)> = Vec::new();
    for (name, source) in templates().into_iter().chain(server_rust()) {
        used.extend(
            message_ids_used(&source)
                .into_iter()
                .map(|id| (name.clone(), id)),
        );
    }
    for status in [
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::METHOD_NOT_ALLOWED,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::INTERNAL_SERVER_ERROR,
    ] {
        let (title, text) = error_messages(status);
        used.push(("error_messages".to_owned(), title.to_owned()));
        used.push(("error_messages".to_owned(), text.to_owned()));
    }
    assert!(
        used.iter().any(|(_, id)| id == "home-intro"),
        "scanner reads templates"
    );
    assert!(
        used.iter().any(|(_, id)| id == "gallery-long-word"),
        "scanner reads Rust"
    );
    for (name, id) in used {
        assert!(known.contains(&id), "{name}: missing Fluent message {id}");
    }
    for (code, _) in ALLERGEN_ICONS {
        let id = format!("allergen-{code}");
        assert!(known.contains(&id), "missing Fluent message {id}");
    }
}

#[test]
fn every_fluent_message_is_used() {
    let translator = Translator::dutch().expect("Dutch texts");
    let sources: Vec<(String, String)> = templates().into_iter().chain(shipped_rust()).collect();
    let literals: BTreeSet<&str> = sources
        .iter()
        .flat_map(|(_, source)| string_literals(source))
        .collect();
    for id in translator.message_ids() {
        let dynamic = DYNAMIC_PREFIXES.iter().any(|prefix| id.starts_with(prefix));
        let used = literals.contains(id.as_str()) || RESERVED.contains(&id.as_str());
        assert!(dynamic || used, "Fluent message {id} is never used");
    }
    for id in RESERVED {
        assert!(
            translator.message_ids().iter().any(|known| known == id),
            "{id}"
        );
    }
}

/// Where the back office's texts come from (ADR 0060): staff templates and code, the shared
/// components and page frame, and the staff PDFs and CSVs of the production crate.
const STAFF_SOURCES: &[&str] = &[
    "templates/staff",
    "templates/components",
    "templates/base.html",
    "templates/error.html",
    "apps/server/src/backoffice",
    "apps/server/src/components.rs",
    "apps/server/src/pages.rs",
    "apps/server/src/staff.rs",
    "apps/server/src/staff_session.rs",
    "apps/server/src/staff_email.rs",
    "apps/server/src/staff_passkey.rs",
    "crates/production/src",
    "crates/jobs/src/operations.rs",
    "crates/notify/src/compose/staff.rs",
];
/// Shop-only components, and the label files, which stay Dutch.
const NOT_STAFF: &[&str] = &[
    "templates/components/cart.html",
    "templates/components/drop.html",
    "templates/components/order.html",
    "crates/production/src/label_files.rs",
    "crates/production/src/tests.rs",
];
/// Texts that staff code sends to customers or writes for the public, such as the standard
/// Instagram post (ADR 0066), so they are only in Dutch.
const DUTCH_FROM_STAFF: &[&str] = &[
    "refund-description",
    "instagram-template-baked",
    "instagram-template-baked-no-menu",
    "instagram-template-charity",
    "instagram-template-order",
    "instagram-template-order-open",
    "instagram-template-pickup",
];

fn staff_sources() -> Vec<(String, String)> {
    let mut files = Vec::new();
    for source in STAFF_SOURCES {
        let path = repo().join(source);
        if path.is_dir() {
            files_under(&path, "html", &mut files);
            files_under(&path, "rs", &mut files);
        } else {
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{source}: {e}"));
            files.push(((*source).to_owned(), text));
        }
    }
    files.retain(|(name, _)| !NOT_STAFF.contains(&name.as_str()));
    assert!(
        files.len() > 100,
        "found only {} staff sources",
        files.len()
    );
    files
}

/// Every Dutch id that a staff page, staff PDF or staff CSV names has an English text.
#[test]
fn every_back_office_text_exists_in_english() {
    let dutch = Translator::dutch().expect("Dutch texts");
    let english = Translator::english().expect("English texts");
    let known = english.message_ids();
    let mut missing = Vec::new();
    for (name, source) in staff_sources() {
        for literal in string_literals(&source) {
            let is_text = dutch.message_ids().iter().any(|id| id == literal);
            if is_text
                && !DUTCH_FROM_STAFF.contains(&literal)
                && !known.iter().any(|id| id == literal)
            {
                missing.push(format!("{name}: {literal}"));
            }
        }
    }
    for (code, _) in ALLERGEN_ICONS {
        let id = format!("allergen-{code}");
        if !known.contains(&id) {
            missing.push(id);
        }
    }
    missing.sort();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "missing in locales/en:\n{}",
        missing.join("\n")
    );
}

/// locales/en holds the back office's texts only: the rest stays Dutch (ADR 0060).
#[test]
fn english_texts_are_only_back_office_texts() {
    let english = Translator::english().expect("English texts");
    let sources = staff_sources();
    let literals: BTreeSet<&str> = sources
        .iter()
        .flat_map(|(_, source)| string_literals(source))
        .collect();
    let dates = [
        "weekday",
        "weekday-short",
        "month",
        "month-short",
        "date-long",
        "date-short",
        "date-short-year",
    ];
    for id in english.message_ids() {
        let dynamic = DYNAMIC_PREFIXES.iter().any(|prefix| id.starts_with(prefix));
        assert!(
            dynamic || dates.contains(&id.as_str()) || literals.contains(id.as_str()),
            "{id} is in locales/en but no back office page uses it"
        );
        assert!(
            !DUTCH_FROM_STAFF.contains(&id.as_str()),
            "{id} goes to customers"
        );
    }
}

#[test]
fn template_checker_catches_planted_violations() {
    for bad in [
        "<p style=\"color: red\">x</p>",
        "<STYLE>p{}</STYLE>",
        "<script>alert(1)</script>",
        "<a href=\"#\" onclick=\"x()\">x</a>",
        "{{ text|safe }}",
        "<p style = \"x\">",
        "<a href=\"x\"onclick=\"y\">",
        "<a onclick = \"y\">",
        "<button hx-on:click=\"y\">",
        "<a href=\"javascript:x()\">",
        "{{ text|escape(\"none\") }}",
        "{{ text | e(\"none\") }}",
        "{{ text | escape ( \"none\" ) }}",
        "{{ text | safe }}",
        "{% filter escape(\"none\") %}x{% endfilter %}",
        "{% filter e(\"none\") %}x{% endfilter %}",
        "{% filter safe %}x{% endfilter %}",
        "<p class='a'>",
        "<p class=a>",
    ] {
        assert!(!template_problems(bad).is_empty(), "{bad}");
    }
    let good = "<script src=\"/x.js\" defer></script><p class=\"a\">on</p>{% let one = 1 %}{% if online == x %}{% endif %}{{ cache(\"none\") }}";
    assert!(template_problems(good).is_empty());
}

#[test]
fn css_checker_catches_planted_violations() {
    let tokens = Tokens {
        breakpoints: vec!["36rem".to_owned()],
        variables: [
            "--color-text",
            "--color-black",
            "--space-1",
            "--space-2",
            "--size-tile",
        ]
        .map(str::to_owned)
        .into(),
    };
    for bad in [
        ".a { color: #fff; }",
        ".a { color: rgb(0 0 0); }",
        ".a { color: red; }",
        ".a { background: var(--color-black) papayawhip; }",
        ".a { padding: 12px; }",
        ".a { margin: 0 1.5rem; }",
        ".a { width: calc(var(--space-1) * 3); }",
        ".a { --my-colour: var(--color-black); }",
        "@media (min-width: 40rem) { .a { color: var(--color-text); } }",
        "@keyframes spin { to { transform: rotate(1turn); } }",
        "/* fine */ .a { color: var(--color-text) } .b { font-size: 2em }",
        "@font-face { font-family: \"X\"; font-display: 2s; }",
        ".a { color: var(--color-text, red); }",
        ".a { padding: var(--space-9); }",
        "@import url(x.css);",
        ".a { color: color-mix(in srgb, var(--color-text), var(--color-black)); }",
        ".a { color: CanvasText; }",
        ".a { font-size: larger; }",
        ".a { border: thin solid var(--color-text); }",
        ".a::after { content: \"Verplicht\"; }",
        ".a { background: url(x.png); }",
        ".a { font-family: \"Comic Sans MS\"; }",
        ".a { font-family: Arial, var(--color-text); }",
    ] {
        assert!(!css_problems(bad, &tokens).is_empty(), "{bad}");
    }
    let good = "/* #fff 12px red */ .a { color: var(--color-text); flex: 1 1 var(--size-tile); \
        clip-path: inset(50%); border-left: var(--space-1) solid currentColor; }\n\
        @media (min-width: 36rem) { .a:hover { margin: 0 var(--space-2); } }\n\
        @font-face { font-family: \"Inter\"; src: url(\"fonts/inter.woff2\") format(\"woff2\"); \
        font-weight: 100 900; }";
    assert_eq!(css_problems(good, &tokens), Vec::<String>::new());
}

#[test]
fn class_checker_reads_branches_and_refuses_expressions() {
    assert_eq!(
        template_classes(
            "<p class=\"a {% if x %}b{% else %}c{% endif %}\"></p><b class=\"d\"></b>"
        )
        .expect("classes"),
        ["a", "b", "c", "d"]
    );
    assert_eq!(
        template_classes(
            "<b class=\"x {% if v == \"s\" %}x-s{% else if v == \"d\" %}x-d{% endif %}\" {# class=\"no\" #}>"
        )
        .expect("classes"),
        ["x", "x-s", "x-d"]
    );
    assert!(template_classes("<p class=\"button-{{ variant }}\"></p>").is_err());
    assert_eq!(
        template_classes("<p\n  class = \"nope\">").expect("classes"),
        ["nope"]
    );
    let classes =
        css_classes(".a, .b:hover > .c-d { x: y; } @media (min-width: 1rem) { .e { z: w; } }");
    assert_eq!(
        classes.into_iter().collect::<Vec<_>>(),
        ["a", "b", "c-d", "e"]
    );
}

#[test]
fn message_scanner_finds_literal_ids() {
    assert_eq!(
        message_ids_used(
            "{{ layout.t(\"a-b\")? }} {{ layout.t(x)? }} {{ layout.asset(\"x.css\") }} \
             i18n.t(\"c\", None) t_count(\"d\", n) format!(\"e\") assert(\"f\")"
        ),
        ["a-b", "c", "d"]
    );
    assert_eq!(
        message_ids_used(
            "t(&state, \"g\") t_with(state, \"h\", &[]) t_count(state, \"i\", 2) at(state, \"j\")"
        ),
        ["g", "h", "i"]
    );
}

/// design/staff.css only styles the back office (ADR 0055): every selector starts inside
/// the staff shell or its rail, so a shop page that loaded it would still look the same.
#[test]
fn staff_styles_stay_inside_the_staff_shell() {
    let css = std::fs::read_to_string(repo().join("design/staff.css")).expect("staff.css");
    let mut selectors = 0;
    for (selector, _) in css_rules(&css) {
        if selector.is_empty() || selector.starts_with('@') {
            continue;
        }
        let mut depth = 0;
        let parts = selector.split(|c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        });
        for part in parts {
            let part = part.trim();
            selectors += 1;
            assert!(
                [".staff-shell", ".staff-app", ".staff-rail"]
                    .iter()
                    .any(|scope| part.starts_with(scope)),
                "design/staff.css: {part} is outside the staff shell"
            );
        }
    }
    assert!(selectors > 50, "found only {selectors} selectors");
}

#[test]
fn only_the_staff_layout_and_the_gallery_load_the_staff_style() {
    for (name, source) in templates() {
        let loads = source.contains("asset(\"staff.css\")");
        let allowed = name.ends_with("templates/staff/layout.html")
            || name.ends_with("templates/gallery.html");
        assert_eq!(loads, allowed, "{name}");
    }
}

#[test]
fn every_section_accent_colours_the_staff_controls() {
    let css = std::fs::read_to_string(repo().join("design/staff.css")).expect("staff.css");
    let rules = css_rules(&css);
    for accent in server::backoffice::nav::Accent::ALL {
        let name = accent.name();
        let selector = format!(".staff-shell[data-accent=\"{name}\"]");
        let found = rules.iter().find(|(s, _)| s.starts_with(&selector));
        if accent == server::backoffice::nav::Accent::None {
            assert!(found.is_none(), "{name} keeps the black default");
            continue;
        }
        let (_, declarations) = found.unwrap_or_else(|| panic!("no rule for {selector}"));
        for token in [
            format!("var(--color-section-{name}-bg)"),
            format!("var(--color-section-{name}-text)"),
        ] {
            assert!(
                declarations.iter().any(|d| d.contains(&token)),
                "{selector} does not use {token}"
            );
        }
    }
}

/// The skip link must show above the fixed staff rail when it gets focus.
#[test]
fn the_skip_link_stacks_above_the_staff_rail() {
    let z_index = |file: &str, selector: &str| -> i32 {
        let css = std::fs::read_to_string(repo().join(file)).expect("css");
        css_rules(&css)
            .into_iter()
            .filter(|(s, _)| s == selector)
            .flat_map(|(_, declarations)| declarations)
            .find_map(|d| {
                let (property, value) = d.split_once(':')?;
                (property.trim() == "z-index").then(|| value.trim().parse().expect("number"))
            })
            .unwrap_or_else(|| panic!("{file}: {selector} has no z-index"))
    };
    assert!(
        z_index("design/app.css", ".skip-link")
            > z_index("design/staff.css", ".staff-app .staff-rail")
    );
}

/// A visually hidden label is absolutely positioned. Inside a scroll container that is not
/// positioned it anchors to the page instead, sticks out of the container and makes the
/// whole page scroll sideways on a phone.
#[test]
fn scroll_containers_anchor_what_they_hide() {
    let declared = |declaration: &str, wanted: &[&str]| -> Option<String> {
        let (property, value) = declaration.split_once(':')?;
        wanted
            .contains(&property.trim())
            .then(|| value.trim().to_owned())
    };
    let mut containers = 0;
    for (file, css) in stylesheets() {
        let rules = css_rules(&css);
        for (selector, declarations) in &rules {
            let scrolls = declarations.iter().any(|d| {
                declared(d, &["overflow", "overflow-x", "overflow-y"])
                    .is_some_and(|value| value.contains("auto") || value.contains("scroll"))
            });
            if !scrolls {
                continue;
            }
            containers += 1;
            let positioned = rules.iter().any(|(other, declarations)| {
                other == selector
                    && declarations
                        .iter()
                        .any(|d| declared(d, &["position"]).is_some_and(|value| value != "static"))
            });
            assert!(positioned, "{file}: {selector} scrolls but has no position");
        }
    }
    assert!(containers >= 2, "found only {containers} scroll containers");
}

/// design/shop.css only styles the shop (ADR 0064): every selector starts at the shop's
/// body class or inside `.shop`, so a back-office page that loaded it would look the same.
#[test]
fn shop_styles_stay_inside_the_shop() {
    let css = std::fs::read_to_string(repo().join("design/shop.css")).expect("shop.css");
    let mut selectors = 0;
    for (selector, _) in css_rules(&css) {
        if selector.is_empty() || selector.starts_with('@') {
            continue;
        }
        let mut depth = 0;
        let parts = selector.split(|c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        });
        for part in parts {
            let part = part.trim();
            selectors += 1;
            assert!(
                [".shop-page ", ".shop ", ":where(.shop) "]
                    .iter()
                    .any(|scope| part.starts_with(scope))
                    || part == ".shop-page",
                "design/shop.css: {part} is outside the shop"
            );
            assert!(
                !part.contains("staff-"),
                "design/shop.css: {part} styles the back office"
            );
        }
    }
    assert!(selectors > 50, "found only {selectors} selectors");
}

/// Only base.html links the shop style and sets the shop's body class. Every back-office
/// page extends one of the two staff layouts, which empty both blocks (ADR 0064).
#[test]
fn the_back_office_stays_out_of_the_shop_style() {
    let layouts = [
        "templates/staff/layout.html",
        "templates/staff/login_layout.html",
    ];
    for (name, source) in templates() {
        let base = name.ends_with("templates/base.html");
        assert_eq!(source.contains("asset(\"shop.css\")"), base, "{name}");
        assert_eq!(source.contains("class=\"shop-page shop\""), base, "{name}");
        if layouts.iter().any(|layout| name.ends_with(layout)) {
            for block in [
                "{% block shop_style %}{% endblock %}",
                "{% block body_attrs %}{% endblock %}",
            ] {
                assert!(source.contains(block), "{name}: {block}");
            }
        } else if name.contains("templates/staff/") {
            assert!(
                !source.contains("{% extends \"base.html\" %}"),
                "{name} must extend a staff layout"
            );
            for block in ["block shop_style", "block body_attrs"] {
                assert!(!source.contains(block), "{name}: {block}");
            }
        }
    }
}

/// Each section colour of the shop (ADR 0064) has its panel, eyebrow and chosen-pill rules.
#[test]
fn every_shop_tone_colours_its_panel() {
    let css = std::fs::read_to_string(repo().join("design/shop.css")).expect("shop.css");
    let rules = css_rules(&css);
    let uses = |selector: &str, token: &str| {
        let (_, declarations) = rules
            .iter()
            .find(|(s, _)| s == selector)
            .unwrap_or_else(|| panic!("no rule for {selector}"));
        assert!(
            declarations.iter().any(|d| d.contains(token)),
            "{selector} does not use {token}"
        );
    };
    for tone in ["peach", "sky", "sage", "lilac", "butter"] {
        let pastel = format!("var(--color-shop-{tone})");
        let ink = format!("var(--color-shop-{tone}-ink)");
        uses(&format!(".shop .panel[data-tone=\"{tone}\"]"), &pastel);
        uses(&format!(".shop [data-tone=\"{tone}\"] .eyebrow"), &ink);
        let pill = format!(
            ".shop [data-tone=\"{tone}\"] .choice-pill-input:checked:not(:disabled) + .choice-pill-label"
        );
        let pickup = format!(
            ".shop [data-tone=\"{tone}\"] .pickup-input:checked:not(:disabled) + .pickup-option"
        );
        uses(&pill, &ink);
        uses(&format!("{pill},\n{pickup}"), &pastel);
        uses(
            &format!(".shop [data-tone=\"{tone}\"] .stepper-button:hover"),
            &pastel,
        );
    }
}

/// The shop look of emails (ADR 0069) uses only text and background colours that are a
/// `[[pair]]`, which the build holds to WCAG AA. A rule that sets a background sets the
/// text colour with it; any other text colour must pass on every background but the
/// button's, which holds only its own link.
#[test]
fn email_text_colours_are_checked_pairs() {
    const NO_TEXT: [&str; 2] = [".mail-page", ".mail-card"];
    const BUTTON: [&str; 2] = [".mail-button-cell", ".mail-button"];
    let source = std::fs::read_to_string(repo().join("design/tokens.toml")).expect("read");
    let tokens: toml::Table = toml::from_str(&source).expect("tokens.toml");
    let pairs: BTreeSet<(String, String)> = tokens["pair"]
        .as_array()
        .expect("[[pair]]")
        .iter()
        .map(|pair| {
            let name = |key: &str| pair[key].as_str().expect("a colour name").to_owned();
            (name("foreground"), name("background"))
        })
        .collect();
    let css = std::fs::read_to_string(repo().join("design/email.css")).expect("email.css");
    let colour = |declarations: &[String], property: &str| {
        declarations.iter().find_map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            (name.trim() == property).then(|| {
                value
                    .trim()
                    .strip_prefix("var(--color-")
                    .and_then(|value| value.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("{declaration} is not one colour token"))
                    .to_owned()
            })
        })
    };
    let rules: Vec<(String, Option<String>, Option<String>)> = css_rules(&css)
        .into_iter()
        .filter(|(selector, _)| selector.starts_with(".mail-"))
        .map(|(selector, declarations)| {
            assert!(
                colour(&declarations, "background").is_none(),
                "{selector}: use background-color"
            );
            let background = colour(&declarations, "background-color");
            let text = colour(&declarations, "color");
            (selector, background, text)
        })
        .collect();
    let surfaces: BTreeSet<&String> = rules
        .iter()
        .filter(|(selector, ..)| !BUTTON.contains(&selector.as_str()))
        .filter_map(|(_, background, _)| background.as_ref())
        .collect();
    assert!(surfaces.len() >= 3, "found only {surfaces:?}");
    let mut checked = 0;
    for (selector, background, text) in &rules {
        let on: Vec<&String> = match (background, text) {
            (Some(background), Some(_)) => vec![background],
            (Some(_), None) => {
                assert!(
                    NO_TEXT.contains(&selector.as_str()),
                    "{selector} sets a background without a text colour"
                );
                continue;
            }
            (None, Some(_)) => surfaces.iter().copied().collect(),
            (None, None) => continue,
        };
        let text = text.as_ref().expect("a text colour");
        for background in on {
            assert!(
                pairs.contains(&(text.clone(), background.clone())),
                "{selector}: {text} on {background} is not a [[pair]]"
            );
            checked += 1;
        }
    }
    assert!(checked >= 20, "checked only {checked} combinations");
}

/// On a touch screen every back-office control is at least `size.target` high, from one
/// rule set; a mouse keeps the denser sizes.
#[test]
fn staff_controls_are_finger_sized_on_a_touch_screen() {
    let css = std::fs::read_to_string(repo().join("design/staff.css")).expect("staff.css");
    let query = "@media (pointer: coarse) {";
    assert_eq!(
        css.matches(query).count(),
        1,
        "one touch rule set in staff.css"
    );
    let start = css.find(query).expect("touch rule set") + query.len();
    let mut depth = 1;
    let end = css[start..]
        .char_indices()
        .find_map(|(at, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(start + at)
        })
        .expect("closing brace");
    assert!(
        css[end + 1..].trim().is_empty(),
        "the touch rule set comes last in staff.css, so it wins over the denser sizes"
    );
    let rules = css_rules(&css[start..end]);
    let tall = |control: &str| {
        rules.iter().any(|(selector, declarations)| {
            selector.contains(control)
                && declarations.iter().any(|d| {
                    d.split_once(':').is_some_and(|(property, value)| {
                        ["min-height", "height"].contains(&property.trim())
                            && value.trim() == "var(--size-target)"
                    })
                })
        })
    };
    for control in [
        ".button",
        ".button-small",
        ".field-input",
        ".table .field-input",
        ".staff-nav-link",
        ".link-row a",
        ".segmented-item",
        ".chip",
        ".toast-action",
        ".toast-close",
    ] {
        assert!(
            tall(control),
            "{control} is not size.target high on a touch screen"
        );
    }
}
