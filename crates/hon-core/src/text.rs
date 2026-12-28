//! A novel chapter's text: HTML from a site or an EPUB turned into the few kinds of block the
//! readers draw. Scripts, hidden text and nearly all styling are dropped.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

use anyhow::bail;
use regex::Regex;
use scraper::node::Element;
use scraper::{ElementRef, Node};

use crate::model::PageRef;
use crate::plugins::host::html::{self, MAX_DEPTH, Refused};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChapterText {
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading {
        /// 1 to 6, as in HTML.
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        spans: Vec<Span>,
        align: Align,
        quote: bool,
    },
    Image {
        page: PageRef,
        alt: String,
    },
    /// A scene break: `<hr>`, or a line of nothing but `***` and the like.
    Rule,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// A run of text in one style. A `\n` in it is a line break within the paragraph.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
}

impl Block {
    /// The block's text without its styles; empty for images and rules.
    pub fn text(&self) -> String {
        match self {
            Block::Heading { spans, .. } | Block::Paragraph { spans, .. } => {
                spans.iter().map(|s| s.text.as_str()).collect()
            }
            Block::Image { .. } | Block::Rule => String::new(),
        }
    }
}

impl ChapterText {
    /// The text of `html` as a source plugin returned it. Images need an absolute `http` or
    /// `https` address; others are left out. Can take a moment on a long chapter, so call it
    /// off the async threads.
    pub fn from_html(html: &str) -> anyhow::Result<ChapterText> {
        let image = |src: &str| {
            let url = match src.strip_prefix("//") {
                Some(rest) => format!("https://{rest}"),
                None => src.to_string(),
            };
            reqwest::Url::parse(&url)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .map(String::from)
        };
        Ok(ChapterText {
            blocks: parse(html, &Styles::default(), &image)?.blocks,
        })
    }

    pub fn words(&self) -> usize {
        self.blocks
            .iter()
            .map(|b| b.text().split_whitespace().count())
            .sum()
    }
}

/// How fast hon takes people to read, in words a minute.
const READING_SPEED: usize = 240;

/// About how many minutes `words` take to read, at least one.
pub fn minutes(words: usize) -> usize {
    ((words + READING_SPEED / 2) / READING_SPEED).max(1)
}

/// Where a search found something: a block and the bytes of its [`Block::text`].
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub block: usize,
    pub range: Range<usize>,
}

impl ChapterText {
    /// Every place that says `query`, ignoring case and which kind of quotes it has.
    pub fn find(&self, query: &str) -> Vec<Found> {
        let query: Vec<char> = query.trim().chars().map(fold).collect();
        let mut found = Vec::new();
        if query.is_empty() {
            return found;
        }
        for (block, b) in self.blocks.iter().enumerate() {
            let text = b.text();
            let chars: Vec<(usize, char)> =
                text.char_indices().map(|(i, c)| (i, fold(c))).collect();
            let mut at = 0;
            while at + query.len() <= chars.len() {
                let end = at + query.len();
                if !chars[at..end].iter().map(|(_, c)| c).eq(&query) {
                    at += 1;
                    continue;
                }
                let to = chars.get(end).map_or(text.len(), |(i, _)| *i);
                let range = chars[at].0..to;
                found.push(Found { block, range });
                at = end;
            }
        }
        found
    }
}

fn fold(c: char) -> char {
    match c {
        '‘' | '’' => '\'',
        '“' | '”' => '"',
        '\n' | '\u{a0}' => ' ',
        c => c.to_lowercase().next().unwrap_or(c),
    }
}

/// What CSS can say about text that hon keeps. `None` leaves what's around it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Style {
    bold: Option<bool>,
    italic: Option<bool>,
    align: Option<Align>,
    hidden: bool,
}

impl Style {
    fn of(declarations: &str) -> Style {
        let mut style = Style::default();
        for declaration in declarations.split(';') {
            let Some((name, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = value.to_ascii_lowercase();
            let value = value.trim().trim_end_matches("!important").trim_end();
            match name.trim().to_ascii_lowercase().as_str() {
                "font-weight" => {
                    style.bold = match value {
                        "bold" | "bolder" => Some(true),
                        "normal" | "lighter" => Some(false),
                        _ => value.parse::<u16>().ok().map(|w| w >= 600),
                    }
                }
                "font-style" => {
                    style.italic = match value {
                        "normal" => Some(false),
                        "italic" => Some(true),
                        _ => value.starts_with("oblique").then_some(true),
                    }
                }
                "text-align" => {
                    style.align = match value {
                        "center" => Some(Align::Center),
                        "right" | "end" => Some(Align::End),
                        "left" | "start" | "justify" => Some(Align::Start),
                        _ => None,
                    }
                }
                "display" => style.hidden |= value == "none",
                "visibility" => style.hidden |= value == "hidden",
                _ => {}
            }
        }
        style
    }

    fn add(&mut self, over: Style) {
        self.bold = over.bold.or(self.bold);
        self.italic = over.italic.or(self.italic);
        self.align = over.align.or(self.align);
        self.hidden |= over.hidden;
    }
}

/// The class rules of a book's stylesheets: many books set italics and centered lines with a
/// class instead of a tag. Any other selector is ignored.
#[derive(Clone, Debug, Default)]
pub struct Styles(HashMap<String, Style>);

static COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").expect("a valid regex"));
static RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([^{};]+)\{([^{}]*)\}").expect("a valid regex"));
static CLASS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9]*\.([\w-]+)$").expect("a valid regex"));

impl Styles {
    pub fn add_css(&mut self, css: &str) {
        let css = COMMENT.replace_all(css, "");
        for rule in RULE.captures_iter(&css) {
            let style = Style::of(&rule[2]);
            if style == Style::default() {
                continue;
            }
            for selector in rule[1].split(',') {
                if let Some(class) = CLASS.captures(selector.trim()) {
                    self.0.entry(class[1].to_string()).or_default().add(style);
                }
            }
        }
    }
}

/// The blocks of an HTML page, and which block each element with an `id` starts at (the number
/// of blocks when nothing follows it).
#[derive(Debug, Default)]
pub struct Page {
    pub blocks: Vec<Block>,
    pub anchors: HashMap<String, usize>,
}

/// Reads `html`. `image` turns an image's address as written into the URL of its [`PageRef`],
/// or `None` to leave the image out.
pub fn parse(
    html: &str,
    styles: &Styles,
    image: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<Page> {
    let html = match html::parse(html, &AtomicBool::new(false)) {
        Ok(html) => html,
        Err(Refused::TooDeep) => {
            bail!("the chapter's HTML nests elements more than {MAX_DEPTH} deep")
        }
        Err(Refused::Stopped) => bail!("reading the chapter was stopped"),
    };
    let mut walk = Walk {
        styles,
        image,
        page: Page::default(),
        spans: Vec::new(),
        around: Around::default(),
        space: false,
        breaks: 0,
    };
    walk.children(html.root_element(), Around::default());
    walk.flush();
    Ok(walk.page)
}

/// What the elements around a piece of text say about it.
#[derive(Clone, Copy, Default)]
struct Around {
    bold: bool,
    italic: bool,
    align: Align,
    quote: bool,
    heading: Option<u8>,
    pre: bool,
}

struct Walk<'a> {
    styles: &'a Styles,
    image: &'a dyn Fn(&str) -> Option<String>,
    page: Page,
    /// The paragraph being read, and what was around its first piece of text.
    spans: Vec<Span>,
    around: Around,
    /// Whitespace seen since the last visible character.
    space: bool,
    /// `<br>`s seen since the last visible character.
    breaks: usize,
}

impl Walk<'_> {
    fn children(&mut self, parent: ElementRef<'_>, around: Around) {
        let mut item = 0;
        for node in parent.children() {
            match node.value() {
                Node::Text(text) => self.text(text, around),
                Node::Element(_) => {
                    let Some(child) = ElementRef::wrap(node) else {
                        continue;
                    };
                    let marker = match (child.value().name(), parent.value().name()) {
                        ("li", "ol") => {
                            item += 1;
                            Some(format!("{item}. "))
                        }
                        ("li", _) => Some("• ".to_string()),
                        _ => None,
                    };
                    self.element(child, around, marker);
                }
                _ => {}
            }
        }
    }

    fn element(&mut self, element: ElementRef<'_>, mut around: Around, marker: Option<String>) {
        let el = element.value();
        let name = el.name();
        if is_skipped(name) {
            return;
        }
        let style = self.style(el);
        if style.hidden || el.attr("hidden").is_some() {
            return;
        }
        match name {
            "b" | "strong" => around.bold = true,
            "i" | "em" | "cite" | "dfn" | "var" => around.italic = true,
            "center" => around.align = Align::Center,
            "blockquote" => around.quote = true,
            "pre" => around.pre = true,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                around.heading = Some(name.as_bytes()[1] - b'0');
            }
            _ => {}
        }
        around.bold = style.bold.unwrap_or(around.bold);
        around.italic = style.italic.unwrap_or(around.italic);
        around.align = style.align.unwrap_or(around.align);

        let block = is_block(name);
        if block {
            self.flush();
        }
        for id in [el.attr("id"), el.attr("name").filter(|_| name == "a")]
            .into_iter()
            .flatten()
        {
            let at = self.page.blocks.len();
            self.page.anchors.entry(id.to_string()).or_insert(at);
        }
        match name {
            "br" => self.breaks += 1,
            "hr" => self.rule(),
            "img" | "image" => self.image(el),
            // Only its images: any words in it are drawn at places hon doesn't keep.
            "svg" => {
                for el in element.descendent_elements().map(|e| e.value()) {
                    if el.name() == "image" {
                        self.image(el);
                    }
                }
            }
            "rt" => {
                let reading: String = element.text().collect();
                if !reading.trim().is_empty() {
                    self.text(&format!("({})", reading.trim()), around);
                }
            }
            _ => {
                if matches!(name, "td" | "th") && !self.spans.is_empty() {
                    self.text(" | ", around);
                }
                if let Some(marker) = marker {
                    self.text(&marker, around);
                }
                self.children(element, around);
            }
        }
        if block {
            self.flush();
        }
    }

    /// From the element's classes, then its `align`, then its `style`: the later wins.
    fn style(&self, el: &Element) -> Style {
        let mut style = Style::default();
        if !self.styles.0.is_empty() {
            for class in el.classes() {
                style.add(self.styles.0.get(class).copied().unwrap_or_default());
            }
        }
        if let Some(align) = el.attr("align") {
            style.add(Style::of(&format!("text-align:{align}")));
        }
        if let Some(declarations) = el.attr("style") {
            style.add(Style::of(declarations));
        }
        style
    }

    fn text(&mut self, text: &str, around: Around) {
        for c in text.chars() {
            match c {
                '\n' if around.pre => self.breaks += 1,
                c if c.is_whitespace() => self.space = true,
                // Invisible: zero-width spaces, byte order marks, soft hyphens.
                '\u{200b}' | '\u{2060}' | '\u{feff}' | '\u{ad}' => {}
                c if c.is_control() => {}
                c => self.visible(c, around),
            }
        }
    }

    fn visible(&mut self, c: char, around: Around) {
        // A site that has no paragraphs separates them with an empty line. In `<pre>` too.
        if self.breaks > 1 {
            self.flush();
        }
        match self.spans.last_mut() {
            Some(last) if self.breaks == 1 => last.text.push('\n'),
            Some(last) if self.space => last.text.push(' '),
            Some(_) => {}
            None => self.around = around,
        }
        self.breaks = 0;
        self.space = false;
        match self.spans.last_mut() {
            Some(last) if (last.bold, last.italic) == (around.bold, around.italic) => {
                last.text.push(c);
            }
            _ => self.spans.push(Span {
                text: c.into(),
                bold: around.bold,
                italic: around.italic,
            }),
        }
    }

    /// Ends the paragraph being read.
    fn flush(&mut self) {
        self.space = false;
        self.breaks = 0;
        let spans = std::mem::take(&mut self.spans);
        if spans.is_empty() {
            return;
        }
        let around = self.around;
        if let Some(level) = around.heading {
            self.page.blocks.push(Block::Heading { level, spans });
            return;
        }
        if spans.iter().all(|s| s.text.chars().all(is_ornament)) {
            self.rule();
            return;
        }
        self.page.blocks.push(Block::Paragraph {
            spans,
            align: around.align,
            quote: around.quote,
        });
    }

    fn rule(&mut self) {
        if self.page.blocks.last() != Some(&Block::Rule) {
            self.page.blocks.push(Block::Rule);
        }
    }

    fn image(&mut self, el: &Element) {
        // By local name: an SVG image's address is in `xlink:href`.
        let attr = |name: &str| {
            el.attrs
                .iter()
                .find(|(n, _)| &*n.local == name)
                .map(|(_, v)| v.trim())
                .filter(|v| !v.is_empty())
        };
        // Pages that load images late keep a placeholder in `src`.
        let url = ["data-src", "data-lazy-src", "data-original", "src", "href"]
            .into_iter()
            .filter_map(attr)
            .find_map(self.image);
        let Some(url) = url else {
            return;
        };
        self.flush();
        self.page.blocks.push(Block::Image {
            page: PageRef { url },
            alt: attr("alt").unwrap_or_default().to_string(),
        });
    }
}

/// Elements with nothing to read in them. `rp` holds the parentheses hon puts around ruby
/// readings itself.
fn is_skipped(name: &str) -> bool {
    matches!(
        name,
        "head"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "title"
            | "iframe"
            | "object"
            | "audio"
            | "video"
            | "canvas"
            | "button"
            | "input"
            | "select"
            | "textarea"
            | "rp"
    )
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "center"
            | "dd"
            | "details"
            | "div"
            | "dl"
            | "dt"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "tr"
            | "ul"
    )
}

/// The characters scene breaks are made of.
fn is_ornament(c: char) -> bool {
    c.is_whitespace() || "*＊⁂※✦✧★☆◆◇■□●○•·~～-–—―_=+#♦♢❖❦".contains(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(html: &str) -> Page {
        parse(html, &Styles::default(), &|src| Some(src.to_string())).unwrap()
    }

    /// Each block on a line: headings as `# …`, quotes as `> …`, centered as `^ …`, right as
    /// `$ …`, italics in `_`, bold in `*`, images as `[url alt]`, rules as `---`.
    fn show(blocks: &[Block]) -> Vec<String> {
        let styled = |spans: &[Span]| -> String {
            spans
                .iter()
                .map(|s| {
                    let b = if s.bold { "*" } else { "" };
                    let i = if s.italic { "_" } else { "" };
                    format!("{b}{i}{}{i}{b}", s.text)
                })
                .collect()
        };
        blocks
            .iter()
            .map(|b| match b {
                Block::Heading { level, spans } => {
                    format!("{} {}", "#".repeat(*level as usize), styled(spans))
                }
                Block::Paragraph {
                    spans,
                    align,
                    quote,
                } => {
                    let align = match align {
                        Align::Start => "",
                        Align::Center => "^ ",
                        Align::End => "$ ",
                    };
                    let quote = if *quote { "> " } else { "" };
                    format!("{quote}{align}{}", styled(spans))
                }
                Block::Image { page, alt } => format!("[{} {alt}]", page.url),
                Block::Rule => "---".to_string(),
            })
            .collect()
    }

    fn read(html: &str) -> Vec<String> {
        show(&page(html).blocks)
    }

    #[test]
    fn find_ignores_case_and_quote_style() {
        let html = "<p>Don’t “go”, É said</p><hr><p>don't don't</p>";
        let text = ChapterText::from_html(html).unwrap();
        let said = |query: &str| -> Vec<(usize, String)> {
            let found = text.find(query);
            let cut = |f: &Found| text.blocks[f.block].text()[f.range.clone()].to_string();
            found.iter().map(|f| (f.block, cut(f))).collect()
        };
        assert_eq!(
            said("DON'T"),
            [
                (0, "Don’t".into()),
                (2, "don't".into()),
                (2, "don't".into())
            ]
        );
        assert_eq!(said("\"go\", é"), [(0, "“go”, É".to_string())]);
        assert!(said("  ").is_empty() && said("gone").is_empty());
    }

    #[test]
    fn minutes_are_never_none() {
        assert_eq!([0, 100, 480, 4180].map(minutes), [1, 1, 2, 17]);
    }

    #[test]
    fn paragraphs_headings_and_styles() {
        assert_eq!(
            read(
                "<h2>Chapter 1</h2>\n<p>He  said\n<em>no</em>, <b>twice</b>.</p>\
                 <blockquote><p>A letter.</p></blockquote>\
                 <p style='text-align: center'>~ fin ~</p><p align=right>Me</p>\
                 <center>Mid</center>"
            ),
            [
                "## Chapter 1",
                "He said _no_, *twice*.",
                "> A letter.",
                "^ ~ fin ~",
                "$ Me",
                "^ Mid"
            ]
        );
    }

    #[test]
    fn breaks_split_paragraphs_only_when_doubled() {
        assert_eq!(
            read("<div>One<br>two <br/> <br>three<br></div>four<br><br><br>five"),
            ["One\ntwo", "three", "four", "five"]
        );
        assert_eq!(read("<pre>a  b\nc\n\nd</pre>"), ["a b\nc", "d"]);
    }

    #[test]
    fn empty_and_invisible_text_makes_no_block() {
        assert_eq!(
            read(
                "<p>&nbsp;</p><p> \u{200b}</p><p><span></span></p><p>\u{3000}\u{3000}Real\u{ad}ly\u{7}</p>"
            ),
            ["Really"]
        );
        assert!(read("").is_empty());
    }

    #[test]
    fn scripts_and_hidden_text_are_dropped() {
        assert_eq!(
            read(
                "<title>T</title><style>p{}</style><script>var a='<p>x</p>'</script>\
                 <p hidden>a</p><p style='DISPLAY : none !important'>b</p>\
                 <noscript><p>c</p></noscript><button>Next</button>\
                 <p>Keep<span style='visibility:hidden'>stolen</span></p>"
            ),
            ["Keep"]
        );
    }

    #[test]
    fn scene_breaks_become_one_rule() {
        assert_eq!(
            read("<p>a</p><p>* * *</p><hr><p>◇</p><p>b</p><p>…</p><p>*shrugs*</p>"),
            ["a", "---", "b", "…", "*shrugs*"]
        );
    }

    #[test]
    fn lists_tables_and_ruby() {
        assert_eq!(
            read("<ol><li>One</li><li>Two</li></ol><ul><li>Dot</li></ul>"),
            ["1. One", "2. Two", "• Dot"]
        );
        assert_eq!(
            read(
                "<table><tr><td>Name</td><td>Ainz</td></tr><tr><td><p>LV</p></td><td>100</td></tr></table>"
            ),
            ["Name | Ainz", "LV", "100"]
        );
        assert_eq!(
            read("<p><ruby>漢字<rp>(</rp><rt>かんじ</rt><rp>)</rp></ruby>だ</p>"),
            ["漢字(かんじ)だ"]
        );
    }

    #[test]
    fn images_split_the_text_around_them() {
        assert_eq!(
            read("<p>a<img src=1.jpg alt='A map'>b<img alt=x></p>"),
            ["a", "[1.jpg A map]", "b"]
        );
        assert_eq!(
            read(
                "<svg viewBox='0 0 1 1'><title>t</title><image xlink:href='cover.jpg'/><text>no</text></svg>"
            ),
            ["[cover.jpg ]"]
        );
    }

    #[test]
    fn plugin_images_need_a_web_address() {
        let text = ChapterText::from_html(
            "<img src='data:image/gif;base64,R0' data-src='https://x.test/1.jpg'>\
             <img src='//x.test/2.jpg'><img src='/3.jpg'><img src='file:///etc/passwd'>",
        )
        .unwrap();
        assert_eq!(
            show(&text.blocks),
            ["[https://x.test/1.jpg ]", "[https://x.test/2.jpg ]"]
        );
    }

    #[test]
    fn classes_style_text_through_the_stylesheet() {
        let mut styles = Styles::default();
        styles.add_css(
            "@charset 'utf-8'; /* .a { font-style: italic } */
             .thought, p.note { font-style: italic; color: red }
             @media screen { .mid { text-align: center } }
             .strong { font-weight: 700 } .gone { display: none } .plain{font-style:normal}
             div .nested { font-weight: bold }",
        );
        let html = "<p class='x mid'><span class=thought>Hm.</span> <span class=strong>Yes</span></p>\
             <p class=gone>no</p><p class=nested>n</p><p class=a>a</p>\
             <i>in <span class=plain>out</span></i>";
        let page = parse(html, &styles, &|_| None).unwrap();
        assert_eq!(show(&page.blocks), ["^ _Hm. _*Yes*", "n", "a", "_in _out"]);
    }

    #[test]
    fn anchors_point_at_the_block_that_follows() {
        let page = page(
            "<p>a</p><a id=one></a><h2>b</h2><p>c <span id=mid>d</span></p><div id=two><p>e</p></div><a name=end></a>",
        );
        let at = |id: &str| page.anchors.get(id).copied();
        assert_eq!(
            [at("one"), at("mid"), at("two"), at("end"), at("none")],
            [Some(1), Some(2), Some(3), Some(4), None]
        );
        assert_eq!(page.blocks.len(), 4);
    }

    #[test]
    fn words_are_counted_and_deep_nesting_refused() {
        let text = ChapterText::from_html("<h1>One two</h1><p>three <i>four</i><hr>").unwrap();
        assert_eq!(text.words(), 4);
        let deep = "<div>".repeat(MAX_DEPTH + 10);
        let err = ChapterText::from_html(&deep).unwrap_err().to_string();
        assert!(err.contains("deep"), "{err}");
        // The deepest it takes, on the small stack a tokio blocking thread has.
        let fits = "<div>".repeat(MAX_DEPTH - 2) + "x";
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || assert_eq!(ChapterText::from_html(&fits).unwrap().words(), 1))
            .unwrap()
            .join()
            .unwrap();
    }
}
