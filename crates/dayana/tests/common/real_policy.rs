//! La política REAL de Windows para las pruebas de integración (W-07b T4): las mismas carpetas conocidas
//! y el mismo resolutor que `main_windows::install_policy`. La política es de todo el proceso: cada
//! binario de pruebas la instala una sola vez, y todos sus tests comparten esta.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use dayana::platform::windows::path_resolver::RealResolver;
use dayana::policy::windows::paths::KnownFolders;
use dayana::policy::windows::wiring::{self, WinPolicy};
use dayana_common::paths::Paths;
use dayana_win32::{KnownFolder, known_folder, system_dir};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Las carpetas con que se instaló la política.
pub struct Real {
    pub profile: PathBuf,
    pub system32: PathBuf,
    pub program_files: PathBuf,
    pub paths: Paths,
}

/// Instala la política real una vez y devuelve con qué carpetas.
pub fn install() -> &'static Real {
    static REAL: OnceLock<Real> = OnceLock::new();
    REAL.get_or_init(|| {
        let folder = |f| known_folder(f).expect("carpeta conocida del sistema");
        let (profile, roaming, local) = (
            folder(KnownFolder::Profile),
            folder(KnownFolder::RoamingAppData),
            folder(KnownFolder::LocalAppData),
        );
        let (program_data, program_files) = (
            folder(KnownFolder::ProgramData),
            folder(KnownFolder::ProgramFiles),
        );
        let system32 = system_dir().expect("System32");
        let paths = Paths::resolve_windows(&profile, &roaming, &local);
        let text = |p: &PathBuf| p.to_string_lossy().into_owned();
        let kf = KnownFolders::new(
            &text(&profile),
            &text(&roaming),
            &text(&local),
            &text(&program_data),
            &text(&program_files),
            &text(&system32),
        )
        .expect("carpetas conocidas válidas");
        wiring::install(WinPolicy::new(kf, paths.clone(), Box::new(RealResolver)))
            .expect("la política se instala una sola vez por binario de pruebas");
        Real {
            profile,
            system32,
            program_files,
            paths,
        }
    })
}
