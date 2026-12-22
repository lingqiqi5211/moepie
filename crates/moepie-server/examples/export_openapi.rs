//! `cargo run -p moepie-server --example export_openapi`
use std::{io, path::Path};

use moepie_core::fs_store::{Access, write_atomic};

fn main() -> io::Result<()> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/contracts/openapi.json");
    let bytes = moepie_server::openapi_json()?;
    write_atomic(&file, &bytes, Access::Shared)
}
