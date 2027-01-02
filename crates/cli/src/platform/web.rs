//! Embedded local Web UI assets. No provider credentials are ever embedded.

pub const INDEX_HTML: &str = include_str!("../../../../web/index.html");
pub const APP_JS: &str = concat!(
    include_str!("../../../../web/language.js"),
    "\n;",
    include_str!("../../../../web/settings.js"),
    "\n;",
    include_str!("../../../../web/git.js"),
    "\n;",
    include_str!("../../../../web/question.js"),
    "\n;",
    include_str!("../../../../web/app.js")
);
pub const STYLES_CSS: &str = concat!(
    include_str!("../../../../web/styles.css"),
    "\n",
    include_str!("../../../../web/question.css"),
    "\n",
    include_str!("../../../../web/git.css")
);
