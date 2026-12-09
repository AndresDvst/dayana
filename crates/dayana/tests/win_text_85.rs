//! #85 (RF-05, ADR-67): el cableado de la integridad Baja solo compila en Windows y Wine no la aplica,
//! así que en Linux se vigila como texto, sobre el código de producción (hasta el primer módulo de
//! pruebas). Si el código cambia de forma, se actualiza aquí a propósito.
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

const REAL_WINDOWS: &str = include_str!("../src/exec/real_windows.rs");
const WIN32: &str = include_str!("../../dayana-win32/src/lib.rs");

fn production(source: &str) -> String {
    let source = source.replace("\r\n", "\n");
    let marker = concat!("#[cfg", "(test)]");
    let (production, _) = source
        .split_once(marker)
        .expect("el archivo debía tener un módulo de pruebas");
    production.to_owned()
}

fn requires(production: &str, block: &str) {
    assert!(
        production.contains(block),
        "falta en producción, tal cual:\n{block}"
    );
}

/// El modo decide el lanzador, y un fallo del elegido no cae al otro: se anota y no se ejecuta nada.
#[test]
fn the_runner_picks_the_low_barrier_by_mode_and_never_falls_back_85() {
    let production = production(REAL_WINDOWS);
    requires(
        &production,
        concat!(
            "        let spawn = if spec.mode.",
            "low_integrity() {\n",
            "            barrier_spawn_low\n",
            "        } else {\n",
            "            barrier_spawn\n",
            "        };\n",
            "        let child = match tokio::task::spawn_blocking(move || spawn(&barrier)).await {\n",
            "            Ok(Ok(child)) => child,\n",
            "            Ok(Err(e)) => {\n",
            "                out.launch_error = Some(barrier_failed(&e));\n",
            "                return out;\n",
            "            }\n",
            "            Err(e) => {\n",
            "                out.launch_error = Some(barrier_failed(&io::Error::other(e)));\n",
            "                return out;\n",
            "            }\n",
            "        };\n",
        ),
    );
    // Los dos del `use` y los dos de la elección: ningún otro lanzamiento (ni un reintento en Media).
    assert_eq!(production.matches(concat!("barrier_", "spawn")).count(), 4);
}

#[test]
fn barrier_spawn_low_uses_the_low_integrity_configuration_85() {
    let production = production(WIN32);
    requires(
        &production,
        concat!(
            "pub fn barrier_spawn_",
            "low(spec: &BarrierSpec) -> io::Result<BarrierChild> {\n",
            "    spawn_barrier_child(&RealSys::UNAPPROVED, spec)\n",
            "}\n",
        ),
    );
    requires(
        &production,
        concat!(
            "    const UNAPPROVED: Self = ",
            "Self {\n",
            "        low_integrity: true,\n",
            "        ..Self::PRODUCTION\n",
            "    };\n",
        ),
    );
}

/// Si no se puede bajar la integridad no hay token: el error sube, no se traga.
#[test]
fn a_failure_lowering_the_integrity_is_propagated_85() {
    let production = production(WIN32);
    requires(
        &production,
        concat!(
            "        if self.low_integrity {\n",
            "            set_token_low_",
            "integrity(&restricted)?;\n",
            "        }\n",
            "        Ok(restricted)\n",
            "    }\n",
        ),
    );
    requires(
        &production,
        concat!(
            "    if ok == 0 {\n",
            "        return Err(last_error(\"SetTokenInformation(Token",
            "IntegrityLevel)\"));\n",
            "    }\n",
            "    Ok(())\n",
            "}\n",
        ),
    );
}
