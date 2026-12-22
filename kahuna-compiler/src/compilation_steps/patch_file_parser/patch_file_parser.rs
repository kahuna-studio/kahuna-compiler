use kahuna_patch::patch_graph::PatchGraph;
use crate::inputs::File;
use eyre::Result;

/// Parses patch.json. Returns error if parsing fails.
pub fn parse_patch_graph(contents: &str, _file: File) -> Result<PatchGraph> {
    Ok(contents.parse::<PatchGraph>()?)
}
