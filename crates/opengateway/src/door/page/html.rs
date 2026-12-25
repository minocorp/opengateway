use crate::words::{Part, Text};

// Markup. Whatever a person or a vendor typed or sent can only become part of it through `Render`,
// which escapes it, and a template is part of the program.
#[derive(Debug, Clone, Default)]
pub(super) struct Html(String);

pub(super) trait Render {
    fn render(&self, out: &mut String);
}

impl Render for str {
    fn render(&self, out: &mut String) {
        for c in self.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&#39;"),
                c => out.push(c),
            }
        }
    }
}

impl Render for &str {
    fn render(&self, out: &mut String) {
        str::render(self, out);
    }
}

impl Render for String {
    fn render(&self, out: &mut String) {
        self.as_str().render(out);
    }
}

impl Render for Html {
    fn render(&self, out: &mut String) {
        out.push_str(&self.0);
    }
}

impl<T: Render> Render for Option<T> {
    fn render(&self, out: &mut String) {
        if let Some(value) = self {
            value.render(out);
        }
    }
}

impl<T: Render> Render for Vec<T> {
    fn render(&self, out: &mut String) {
        for value in self {
            value.render(out);
        }
    }
}

macro_rules! render_numbers {
    ($($number:ty),*) => {$(
        impl Render for $number {
            fn render(&self, out: &mut String) {
                out.push_str(&self.to_string());
            }
        }
    )*};
}
render_numbers!(u8, i32, i64, usize);

impl Render for Text {
    fn render(&self, out: &mut String) {
        let mut parts = self.parts().iter().peekable();
        while let Some(part) = parts.next() {
            match part {
                Part::Plain(words) => {
                    let before_a_name = words
                        .strip_suffix(' ')
                        .filter(|_| matches!(parts.peek(), Some(Part::Name(_))));
                    if let Some(vendor) = before_a_name {
                        vendor.render(out);
                        out.push_str("&nbsp;");
                    } else {
                        words.render(out);
                    }
                }
                Part::Name(name) => {
                    out.push_str("<b>");
                    name.render(out);
                    out.push_str("</b>");
                }
            }
        }
    }
}

// Each `{}` of the template takes the next part.
pub(super) fn html(template: &'static str, parts: &[&dyn Render]) -> Html {
    let mut out = String::with_capacity(template.len());
    let mut parts = parts.iter();
    let mut pieces = template.split("{}");
    out.push_str(pieces.next().unwrap_or_default());
    for piece in pieces {
        if let Some(part) = parts.next() {
            part.render(&mut out);
        }
        out.push_str(piece);
    }
    Html(out)
}

// Markup that is part of the program.
pub(super) fn fixed(markup: &'static str) -> Html {
    Html(markup.to_owned())
}

impl Html {
    pub(super) fn into_string(self) -> String {
        self.0
    }
}

impl FromIterator<Html> for Html {
    fn from_iter<I: IntoIterator<Item = Html>>(parts: I) -> Self {
        Self(parts.into_iter().map(|part| part.0).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_or_sent_stays_text() {
        let name = "<script>\"'&";
        let out = html(
            "<p title=\"{}\">{}</p>",
            &[&name, &Text::from("a").account(name)],
        );
        let escaped = "&lt;script&gt;&quot;&#39;&amp;";
        let expected = format!("<p title=\"{escaped}\">a<b>{escaped}</b></p>");
        assert_eq!(out.into_string(), expected);
    }

    #[test]
    fn a_name_stays_on_the_line_of_its_vendor() {
        let out = html(
            "{}",
            &[&Text::from("with ").account("Claude B").say(" now")],
        );
        assert_eq!(out.into_string(), "with Claude&nbsp;<b>B</b> now");
    }

    #[test]
    fn braces_in_what_was_sent_take_no_part() {
        let out = html("{}-{}", &[&"{}", &7_u8]);
        assert_eq!(out.into_string(), "{}-7");
    }
}
