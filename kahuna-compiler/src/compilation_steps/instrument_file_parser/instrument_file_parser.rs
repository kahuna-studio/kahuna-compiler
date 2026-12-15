use crate::inputs::File;
use kahuna_patch::instrument::InstrumentMetadata;
use eyre::Result;

/// Parses instrument.toml. Returns error if parsing fails.
pub fn parse_instrument_metadata(contents: &str, _file: File) -> Result<InstrumentMetadata> {
    Ok(contents.parse::<InstrumentMetadata>()?)
}
