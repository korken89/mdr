//! One set of SVG parsing options, shared by everything that rasterises one.
//!
//! Four places built their own — the three backends and the Mermaid renderer —
//! each with its own copy of the system font database, and each with usvg's
//! defaults. Those defaults include an `xlink:href` resolver that treats the
//! attribute as a path and reads it: `ImageHrefResolver::default_string_resolver`
//! calls `std::fs::read`, and `resources_dir` does not bound it. Validating the
//! drawing mdr was asked for therefore said nothing about the files that drawing
//! points at.
//!
//! Here the string resolver refuses every such reference. The data resolver is
//! kept,
//! so a picture embedded in the SVG as a `data:` URI still draws — that is the
//! author's own bytes, already inside the file mdr checked.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

/// The system fonts, loaded once for the whole process rather than once per
/// call site.
fn fontdb() -> &'static Arc<usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
}

/// Parsing options that follow no reference of their own.
///
/// They do read the system fonts, once; what they refuse is a reference the
/// drawing itself names.
pub fn options() -> usvg::Options<'static> {
    let mut options = usvg::Options {
        fontdb: Arc::clone(fontdb()),
        ..Default::default()
    };
    options.image_href_resolver = usvg::ImageHrefResolver {
        // Embedded data still draws.
        resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
        // A reference to anything else does not. mdr resolves the images a
        // document asks for itself, with the project root as the boundary; a
        // path reached through an SVG would go around that.
        resolve_string: Box::new(|_href, _options| None),
    };
    options
}

/// The colour scheme a drawing is rasterised for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Dark,
    Light,
}

impl Scheme {
    /// The scheme as CSS spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// Whether the drawing may look different in the two schemes.
pub fn follows_scheme(svg: &str) -> bool {
    svg.contains("prefers-color-scheme")
}

/// Parse a drawing as it looks in `scheme`, with [`options`].
pub fn parse(svg: &str, scheme: Scheme) -> Result<usvg::Tree, usvg::Error> {
    usvg::Tree::from_str(&apply_scheme(svg, scheme), &options())
}

/// Unwrap the `@media (prefers-color-scheme: …)` blocks that match `scheme`.
///
/// usvg skips every at-rule. The rules are unwrapped where they stand, because
/// a sheet passed through `usvg::Options` loses to the drawing's own rules.
/// A query with any other condition stays as it is, and so stays skipped.
fn apply_scheme(svg: &str, scheme: Scheme) -> Cow<'_, str> {
    if !follows_scheme(svg) {
        return svg.into();
    }
    let name = scheme.name();
    let style = regex::Regex::new(r"(?s)<(?:\w+:)?style\b.*?</(?:\w+:)?style").unwrap();
    // The block holds plain rules, so its braces nest one level deep.
    let block = regex::Regex::new(&format!(
        r"(?i)@media\s*\(\s*prefers-color-scheme\s*:\s*{name}\s*\)\s*\{{((?:[^{{}}]|\{{[^{{}}]*\}})*)\}}"
    ))
    .unwrap();
    style.replace_all(svg, |css: &regex::Captures| {
        block.replace_all(&css[0], "$1").into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::{Scheme, apply_scheme, parse};

    /// The colour in the middle of a 10x10 drawing.
    fn centre(svg: &str, scheme: Scheme) -> [u8; 3] {
        let tree = parse(svg, scheme).expect("a valid SVG");
        let mut pixmap = tiny_skia::Pixmap::new(10, 10).unwrap();
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixmap.as_mut(),
        );
        let pixel = pixmap.pixel(5, 5).unwrap();
        [pixel.red(), pixel.green(), pixel.blue()]
    }

    fn square(css: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><style>{css}</style><rect class="a" width="10" height="10"/></svg>"#
        )
    }

    #[test]
    fn a_media_block_applies_in_its_own_scheme_only() {
        // The base rule comes first, as it usually does: the block has to win
        // over it, which a sheet injected through `usvg::Options` does not.
        let svg = square(
            ".a{fill:#ff0000} @media (prefers-color-scheme: dark){.b{fill:none}.a{fill:#00ff00}} \
             @media(prefers-color-scheme:light) { .a { fill: #0000ff } }",
        );
        assert_eq!(centre(&svg, Scheme::Dark), [0, 255, 0]);
        assert_eq!(centre(&svg, Scheme::Light), [0, 0, 255]);
    }

    #[test]
    fn a_filter_in_a_media_block_recolours_the_shape() {
        let svg = square("@media (prefers-color-scheme: dark){rect{filter:invert(100%)}}");
        assert_eq!(centre(&svg, Scheme::Dark), [255, 255, 255]);
        assert_eq!(centre(&svg, Scheme::Light), [0, 0, 0]);
    }

    #[test]
    fn a_prefixed_style_element_is_read_too() {
        let svg = r#"<svg:svg xmlns:svg="http://www.w3.org/2000/svg" width="10" height="10"><svg:style>@media (prefers-color-scheme: dark){rect{fill:white}}</svg:style><svg:rect width="10" height="10"/></svg:svg>"#;
        assert_eq!(centre(svg, Scheme::Dark), [255, 255, 255]);
        assert_eq!(centre(svg, Scheme::Light), [0, 0, 0]);
    }

    #[test]
    fn everything_else_in_a_drawing_is_left_alone() {
        for svg in [
            square(".a{fill:red}"),
            square("@media print{.a{fill:red}}"),
            square("@media (prefers-color-scheme: dark) and (min-width: 1px){.a{fill:red}}"),
            // Never closed.
            square("@media (prefers-color-scheme: dark){.a{fill:red}"),
            // Text that only talks about a media query.
            "<svg><text>@media (prefers-color-scheme: dark){a}</text></svg>".to_string(),
        ] {
            assert_eq!(apply_scheme(&svg, Scheme::Dark), svg);
        }
    }

    /// A 1x1 transparent PNG, decoded from the base64 below.
    const ONE_PIXEL_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0x60,
        0x00, 0x02, 0x00, 0x00, 0x05, 0x00, 0x01, 0xE2, 0x26, 0x05, 0x9B, 0x00, 0x00, 0x00, 0x00,
        0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    /// An SVG that points at a file outside the document must not read it.
    ///
    /// The file here is real and outside any image root the caller declared, so
    /// a resolver that still read it would produce a tree with an image node in
    /// it.
    #[test]
    fn an_svg_cannot_pull_in_a_file_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.png");
        // A real 1x1 PNG, so the default resolver would have decoded it and
        // produced an image node — which is what makes this test discriminate.
        std::fs::write(&secret, ONE_PIXEL_PNG).unwrap();

        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10"><image xlink:href="{}" width="10" height="10"/></svg>"#,
            secret.display()
        );
        let tree = usvg::Tree::from_str(&svg, &super::options()).expect("a valid SVG");

        fn has_image(group: &usvg::Group) -> bool {
            group.children().iter().any(|node| match node {
                usvg::Node::Image(_) => true,
                usvg::Node::Group(inner) => has_image(inner),
                _ => false,
            })
        }
        assert!(
            !has_image(tree.root()),
            "the referenced file should not have been read"
        );
    }

    /// A picture embedded in the SVG itself still draws: those are the author's
    /// own bytes, inside the file mdr already checked.
    #[test]
    fn an_embedded_picture_still_draws() {
        // A 1x1 transparent PNG.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10"><image xlink:href="data:image/png;base64,{png}" width="10" height="10"/></svg>"#
        );
        let tree = usvg::Tree::from_str(&svg, &super::options()).expect("a valid SVG");

        fn has_image(group: &usvg::Group) -> bool {
            group.children().iter().any(|node| match node {
                usvg::Node::Image(_) => true,
                usvg::Node::Group(inner) => has_image(inner),
                _ => false,
            })
        }
        assert!(has_image(tree.root()), "embedded data should still draw");
    }
}
