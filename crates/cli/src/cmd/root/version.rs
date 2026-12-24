//! Port of `cmd/root/version.go`.

use clap::Args;

use super::Ctx;
use crate::error::Result;
use crate::version::{APP_NAME, COMMIT, VERSION};

#[derive(Args, Debug)]
#[command(
    about = "Print the version information",
    long_about = "Display the version and commit hash"
)]
pub struct VersionCmd {}

impl VersionCmd {
    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        writeln!(ctx.out(), "{APP_NAME} version {VERSION}")?;
        writeln!(ctx.out(), "Commit: {COMMIT}")?;
        Ok(())
    }
}
