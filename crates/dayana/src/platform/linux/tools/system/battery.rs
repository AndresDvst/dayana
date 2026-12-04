//! Batería por sysfs, sin lanzar nada.

use super::{BATTERY_FAILED, MAX_BATTERIES, NO_BATTERY, POWER_SUPPLY};
use crate::exec::ToolOutput;
use crate::tools::validate::clean_field;
use crate::tools::{self, Halted, blocking, done};
use dayana_common::db::Outcome;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// [`battery_in`] sobre el sysfs real, en `spawn_blocking`: leer `capacity` consulta la ACPI del
/// portátil, que puede tardar, y el demonio corre en un solo hilo.
pub(crate) async fn battery(cancel: &CancellationToken) -> ToolOutput {
    // Solo lee: no hay nada hecho que esperar.
    match blocking(
        || battery_in(Path::new(POWER_SUPPLY)),
        cancel,
        Duration::ZERO,
    )
    .await
    {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, tools::CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::error!("system.battery: falló la tarea de lectura: {e}");
            done(Outcome::Error, BATTERY_FAILED)
        }
    }
}

/// Qué es cada fuente de `power_supply`, por su `type` y su `scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Batería del equipo.
    Battery,
    /// Cargador, o batería de un periférico (`scope` = `Device`: ratón, mando, auriculares).
    Other,
    /// No se pudo saber qué es: no se leyó su `type`.
    Unreadable,
}

/// Una línea por batería de `root` (en producción, `/sys/class/power_supply`).
///
/// Una fuente que no se puede leer no aborta las demás. Pero si no se pudo leer ninguna batería y
/// algo falló, es `Error`: «no tiene batería» o un `Ok` sin un solo porcentaje serían falsos.
pub fn battery_in(root: &Path) -> ToolOutput {
    let dir = match std::fs::read_dir(root) {
        Ok(dir) => dir,
        // Sin la clase `power_supply`, el núcleo no conoce ninguna fuente de energía.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return done(Outcome::Ok, NO_BATTERY),
        Err(e) => {
            tracing::warn!("system.battery: no se pudo leer {}: {e}", root.display());
            return done(Outcome::Error, BATTERY_FAILED);
        }
    };
    // Fuentes de las que no se supo qué son: alguna podría ser una batería.
    let mut unreadable = 0;
    let mut supplies = Vec::new();
    for entry in dir {
        match entry {
            Ok(entry) => {
                let name = entry.file_name();
                let kind = kind(&root.join(&name));
                if kind == Kind::Unreadable {
                    unreadable += 1;
                }
                supplies.push((name, kind));
            }
            Err(e) => {
                tracing::warn!(
                    "system.battery: no se pudo leer una entrada de {}: {e}",
                    root.display()
                );
                unreadable += 1;
            }
        }
    }
    let mut readable = 0;
    let mut lines = Vec::new();
    for name in pick(supplies) {
        let shown = clean_field(&name.to_string_lossy());
        match reading(&root.join(&name)) {
            Some(text) => {
                readable += 1;
                lines.push(format!("Batería {shown}: {text}"));
            }
            None => lines.push(format!("Batería {shown}: no se pudo leer")),
        }
    }
    // Con alguna línea, que no parezca la lista entera (G2 de F2, SF B3).
    if !lines.is_empty() && unreadable > 0 {
        lines.push(match unreadable {
            1 => "(1 fuente no se pudo leer)".to_owned(),
            n => format!("({n} fuentes no se pudieron leer)"),
        });
    }
    if readable > 0 {
        done(Outcome::Ok, lines.join("\n"))
    } else if !lines.is_empty() {
        // Todas fallaron: se dice cuáles, pero no es una respuesta.
        done(Outcome::Error, lines.join("\n"))
    } else if unreadable > 0 {
        done(Outcome::Error, BATTERY_FAILED)
    } else {
        done(Outcome::Ok, NO_BATTERY)
    }
}

/// Las baterías que se muestran: las [`MAX_BATTERIES`] primeras por nombre. Ordena antes de filtrar
/// y recortar, para que no dependa del orden en que las dé `read_dir`.
fn pick(mut supplies: Vec<(OsString, Kind)>) -> Vec<OsString> {
    supplies.sort_by(|a, b| a.0.cmp(&b.0));
    supplies
        .into_iter()
        .filter(|(_, kind)| *kind == Kind::Battery)
        .map(|(name, _)| name)
        .take(MAX_BATTERIES)
        .collect()
}

fn kind(dir: &Path) -> Kind {
    match attr(dir, "type") {
        None => Kind::Unreadable,
        Some(kind) if kind != "Battery" => Kind::Other,
        Some(_) => match read_attr(dir, "scope") {
            Ok(scope) if scope == "Device" => Kind::Other,
            Ok(_) => Kind::Battery,
            // Las de ACPI no suelen tenerlo: sin `scope`, la batería es del equipo.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Kind::Battery,
            Err(e) => {
                tracing::warn!(
                    "system.battery: no se pudo leer {}/scope: {e}",
                    dir.display()
                );
                Kind::Battery
            }
        },
    }
}

/// «76 % (cargando)», o `None` si falta un valor: nunca se inventa el porcentaje.
fn reading(dir: &Path) -> Option<String> {
    let capacity = attr(dir, "capacity").and_then(|text| match text.parse::<u8>() {
        Ok(c) if c <= 100 => Some(c),
        _ => {
            tracing::warn!(capacity = %clean_field(&text), "system.battery: capacidad no válida");
            None
        }
    })?;
    let status = match attr(dir, "status")?.as_str() {
        "Charging" => "cargando",
        "Discharging" => "descargando",
        "Full" => "llena",
        "Not charging" => "sin cargar",
        _ => "estado desconocido",
    };
    Some(format!("{capacity} % ({status})"))
}

/// [`read_attr`], con el motivo del fallo al registro.
fn attr(dir: &Path, name: &str) -> Option<String> {
    match read_attr(dir, name) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!(
                "system.battery: no se pudo leer {}/{name}: {e}",
                dir.display()
            );
            None
        }
    }
}

/// El valor de `dir/name`, sin el salto de línea final.
fn read_attr(dir: &Path, name: &str) -> io::Result<String> {
    std::fs::read_to_string(dir.join(name)).map(|text| text.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Kind, pick};
    use std::ffi::OsString;

    #[test]
    fn pick_sorts_before_filtering_and_keeps_the_first_eight_batteries() {
        // Desordenado a propósito, con cargadores que van antes por nombre y fuentes que no son
        // del equipo o no se leyeron: no deben ocupar ninguno de los 8 huecos.
        let mut supplies: Vec<(OsString, Kind)> = [8, 3, 0, 6, 1, 7, 4, 2, 5]
            .iter()
            .map(|i| (OsString::from(format!("BAT{i}")), Kind::Battery))
            .collect();
        for (name, kind) in [
            ("AC2", Kind::Other),
            ("AC0", Kind::Other),
            ("AC1", Kind::Other),
            ("BAT00", Kind::Unreadable),
            ("BAT01", Kind::Other),
        ] {
            supplies.insert(supplies.len() / 2, (OsString::from(name), kind));
        }
        let want: Vec<OsString> = (0..8).map(|i| OsString::from(format!("BAT{i}"))).collect();
        assert_eq!(pick(supplies), want);
    }

    #[test]
    fn pick_without_batteries_is_empty() {
        let supplies = vec![
            (OsString::from("AC"), Kind::Other),
            (OsString::from("X"), Kind::Unreadable),
        ];
        assert!(pick(supplies).is_empty());
    }
}
