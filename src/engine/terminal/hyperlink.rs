use std::{fmt, sync::LazyLock};

use supports_hyperlinks::Stream;

pub static SUPPORTS_HYPERLINKS: LazyLock<bool> =
    LazyLock::new(|| supports_hyperlinks::on(Stream::Stdout));

pub struct Hyperlink<'text, D: fmt::Display, U: fmt::Display> {
    text: &'text D,
    url: U,
}

fn strip_controls(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

impl<D: fmt::Display, U: fmt::Display> fmt::Display for Hyperlink<'_, D, U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *SUPPORTS_HYPERLINKS {
            let url = strip_controls(&self.url.to_string());
            let text = strip_controls(&self.text.to_string());
            write!(f, "\x1B]8;;{url}\x1B\\{text}\x1B]8;;\x1B\\")
        } else {
            write!(f, "{}", self.text)
        }
    }
}

pub trait Hyperlinkable<D: fmt::Display, U: fmt::Display> {
    fn hyperlink(&self, url: U) -> Hyperlink<'_, D, U>;
}

impl<D: fmt::Display, U: fmt::Display> Hyperlinkable<D, U> for D {
    fn hyperlink(&self, url: U) -> Hyperlink<'_, D, U> {
        Hyperlink { text: self, url }
    }
}
