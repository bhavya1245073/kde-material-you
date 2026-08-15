//! KSyntaxHighlighting themes, used by Kate, KWrite, KDevelop and anything else
//! built on KTextEditor.

use anyhow::Result;

use super::Sink;
use crate::paths::Paths;
use crate::theme::Theme;

/// Both modes, since the editors pick a theme by name and not by the current
/// colour scheme.
pub fn write_themes(theme: &Theme, paths: &Paths, sink: &mut Sink) -> Result<()> {
    for dark in [false, true] {
        sink.write(paths.ksyntax_theme(dark), &theme.ksyntax_theme(dark)?)?;
    }

    Ok(())
}
