//! Acciones de sistema en Windows (volumen, batería, bloquear, suspender, apagar…). Esqueleto de RED.

use std::sync::Arc;

use super::Os;
use crate::exec::{ToolOutput, unavailable};
use crate::policy::Authorized;
use tokio_util::sync::CancellationToken;

pub(crate) async fn run(
    _os: Option<&Arc<dyn Os>>,
    _a: &Authorized,
    _cancel: &CancellationToken,
) -> ToolOutput {
    unavailable()
}
