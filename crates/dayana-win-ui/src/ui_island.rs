//! W-10a, tanda B1 (#43, ADR-63, ADR-64): la ventana Slint de la isla. Solo existe en Windows.
//!
//! Esqueleto de la fase RED: la ventana (texto de estado, pulsar abre la ventana normal, estilos de
//! `window_style::apply_island_styles`) llega con GREEN.

use std::rc::Rc;

use crate::ui::UiError;
use crate::{Connector, Link};

/// Elige el *backend* winit de Slint con la ventana creada SIN activarse (`with_active(false)`, que en
/// Windows muestra con `SW_SHOWNOACTIVATE`): la isla no roba el foco al arrancar ni al mostrarse (RF-06.2).
/// Hay que llamarla antes de crear cualquier ventana. Usa la *feature* `unstable-winit-030` de `slint`,
/// que solo activa un `dep:` ya presente en el grafo (sin crates nuevos en `Cargo.lock`).
pub fn select_no_focus_backend() -> Result<(), UiError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|attributes| attributes.with_active(false))
        .select()
        .map_err(UiError::from)
}

/// Muestra la isla y corre hasta que el demonio cierra la tubería. `connector` abre la ventana normal al
/// pulsar la isla. RED: sin hacer.
pub fn run_island(link: Box<dyn Link>, connector: Rc<dyn Connector>) -> Result<(), UiError> {
    let _ = (link, connector);
    todo!("W-10a B1 GREEN: ventana Slint de la isla")
}
