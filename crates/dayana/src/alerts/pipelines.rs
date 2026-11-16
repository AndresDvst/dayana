//! Pipelines fallidos de GitHub y GitLab (F5-U04, RF-08.11).

use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dayana_common::config::{Forge, WatchRepo};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{AlertStore, Level, SEEN_CAP, clip};
use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner};
use crate::policy::blacklist::{SYSTEM_PATH, find_in_dirs};
/// Cada cuántos tics se sondean los pipelines (10 min).
pub const PIPELINE_EVERY: u64 = 10;
/// Plazo de cada `gh` / `glab`.
const PIPELINE_TIMEOUT: Duration = Duration::from_secs(30);
/// Lo que se guarda de su salida: diez ejecuciones en JSON caben de sobra.
const PIPELINE_OUTPUT: usize = 64 * 1024;
/// Conclusiones de `gh` que cuentan como fallo.
const GH_FAILED: [&str; 3] = ["failure", "timed_out", "startup_failure"];
/// Estados de `glab` de un pipeline que aún no ha terminado.
const GLAB_PENDING: [&str; 7] = [
    "created",
    "pending",
    "running",
    "preparing",
    "waiting_for_resource",
    "scheduled",
    "manual",
];

/// En qué está una ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// Aún no terminó: no se marca vista y se vuelve a mirar (A1 de la G2).
    Running,
    /// Terminó y no cuenta como fallo (también cancelada u omitida).
    Passed,
    Failed,
}

/// Una ejecución de un pipeline, con los textos tal cual llegan (se limpian al montar el aviso).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub id: u64,
    pub state: RunState,
    pub workflow: String,
    pub branch: String,
}

/// Lo que se lee de `gh run list --json=…`; el resto de campos se ignora.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRun {
    database_id: u64,
    /// Vacía o `null` mientras está en curso.
    #[serde(default)]
    conclusion: Option<String>,
    workflow_name: String,
    head_branch: String,
}

/// Lo que se lee de `glab ci list --output=json` (C9); `name` puede faltar o venir vacío.
#[derive(serde::Deserialize)]
struct GlabRun {
    id: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "ref")]
    branch: String,
    status: String,
}

/// Las ejecuciones de la salida de `gh` / `glab`, en su orden. La salida es ajena: lo que no sea
/// una lista de objetos con esos campos es `Err`.
pub fn parse_runs(forge: Forge, json: &[u8]) -> Result<Vec<Run>, serde_json::Error> {
    Ok(match forge {
        Forge::Github => serde_json::from_slice::<Vec<GhRun>>(json)?
            .into_iter()
            .map(|r| {
                // `None` y `""` son lo mismo: en curso.
                let conclusion = r.conclusion.unwrap_or_default();
                let state = if conclusion.is_empty() {
                    RunState::Running
                } else if GH_FAILED.contains(&conclusion.as_str()) {
                    RunState::Failed
                } else {
                    RunState::Passed
                };
                Run {
                    id: r.database_id,
                    state,
                    workflow: r.workflow_name,
                    branch: r.head_branch,
                }
            })
            .collect(),
        Forge::Gitlab => serde_json::from_slice::<Vec<GlabRun>>(json)?
            .into_iter()
            .map(|r| Run {
                id: r.id,
                state: if GLAB_PENDING.contains(&r.status.as_str()) {
                    RunState::Running
                } else if r.status == "failed" {
                    RunState::Failed
                } else {
                    RunState::Passed
                },
                workflow: r
                    .name
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("pipeline #{}", r.id)),
                branch: r.branch,
            })
            .collect(),
    })
}

/// Los fallos nuevos de un repositorio. Pura.
#[derive(Debug, Default)]
pub struct PipelineWatch {
    /// La primera pasada ya fijó la base.
    based: bool,
    seen: HashSet<u64>,
    /// Los mismos ids que `seen`, por orden de entrada.
    order: VecDeque<u64>,
}

impl PipelineWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Los fallidos con un id que no se había visto, en orden; marca vistos los ids nuevos que ya
    /// terminaron (lo que sigue en curso se vuelve a mirar en el sondeo siguiente). La primera
    /// llamada solo fija la base y no devuelve nada.
    pub fn new_failures(&mut self, runs: &[Run]) -> Vec<Run> {
        let mut out = Vec::new();
        for run in runs {
            if run.state == RunState::Running || !self.seen.insert(run.id) {
                continue;
            }
            self.order.push_back(run.id);
            if self.order.len() > SEEN_CAP
                && let Some(oldest) = self.order.pop_front()
            {
                self.seen.remove(&oldest);
            }
            if self.based && run.state == RunState::Failed {
                out.push(run.clone());
            }
        }
        self.based = true;
        out
    }
}

/// Sondeos seguidos que fallan en un repositorio antes de avisar en la isla (como Calendar).
const PIPELINE_FAILS_TO_WARN: u32 = 3;

/// Un repositorio vigilado y su estado.
struct Watched {
    repo: WatchRepo,
    watch: PipelineWatch,
    /// Sondeos fallidos seguidos; el primero deja su `warn!` y el tercero, un aviso.
    fails: u32,
}

impl Watched {
    /// Un `warn!` por racha de fallos y, al tercero seguido, un aviso «No puedo comprobar <repo>»
    /// (uno por racha) si hay `alerts`; sin él, solo el `warn!` (falta `glab`, que ya avisó).
    fn failed(&mut self, why: &str, alerts: Option<&AlertStore>) {
        self.fails = self.fails.saturating_add(1);
        if self.fails == 1 {
            tracing::warn!(repo = %self.repo, "no se pudieron leer los pipelines: {why}");
        }
        if self.fails == PIPELINE_FAILS_TO_WARN
            && let Some(alerts) = alerts
        {
            alerts.push(
                Level::Warn,
                &format!("No puedo comprobar {}", clip(&self.repo.to_string())),
            );
        }
    }

    /// Un sondeo correcto: cierra la racha (con su `info!` si la había) y lo cuenta en `debug!`.
    fn polled(&mut self, runs: usize) {
        if self.fails > 0 {
            tracing::info!(repo = %self.repo, fallos = self.fails, "los pipelines vuelven a leerse");
        }
        self.fails = 0;
        tracing::debug!(repo = %self.repo, ejecuciones = runs, "pipelines sondeados");
    }
}

/// El entorno cerrado de `gh` y `glab` (F5.2): solo esto, en este orden. `PATH` es siempre el del
/// sistema (nunca el heredado) y no pasa ninguna clave, ni `GH_TOKEN`, ni `TERM` ni `LD_*`. Lo
/// comparten los pipelines y `AccountStatus` (MB-10b).
pub fn minimal_env(home: &Path, lookup: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    // shortcut: una `home` que no es UTF-8 llega cambiada a `gh`, que no hallará su sesión y el
    // sondeo fallará con su `warn!`; pasar `CmdEnv` a `OsString` si alguna vez hace falta.
    let mut env = vec![
        ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        ("PATH".to_owned(), SYSTEM_PATH.join(":")),
    ];
    for name in ["LANG", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
        if let Some(value) = lookup(name) {
            env.push((name.to_owned(), value));
        }
    }
    for name in ["GH_PROMPT_DISABLED", "GH_NO_UPDATE_NOTIFIER", "NO_COLOR"] {
        env.push((name.to_owned(), "1".to_owned()));
    }
    env
}

/// Sondea `gh run list` / `glab ci list` de `[alerts] watch_repos` cada 10 tics, en serie, y avisa
/// de cada fallo nuevo. No es `run_command`: el argv es fijo y no lleva texto del modelo.
pub struct PipelineMonitor<R: CommandRunner> {
    runner: R,
    repos: Vec<Watched>,
    home: PathBuf,
    /// Donde se buscan `gh` y `glab` (`SYSTEM_PATH` en el demonio), en cada sondeo.
    dirs: Vec<PathBuf>,
    /// El entorno cerrado de los hijos, fijado al crear el monitor.
    env: Vec<(String, String)>,
    /// Ya se avisó de que falta `glab` (una vez en la vida del monitor).
    glab_told: bool,
    /// Propia y nunca cancelada: al cerrar el demonio se suelta el futuro y el ejecutor mata el grupo.
    cancel: CancellationToken,
}

impl<R: CommandRunner> PipelineMonitor<R> {
    pub fn new(
        runner: R,
        repos: &[WatchRepo],
        home: PathBuf,
        dirs: &[PathBuf],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let env = minimal_env(&home, lookup);
        Self {
            runner,
            repos: repos
                .iter()
                .map(|repo| Watched {
                    repo: repo.clone(),
                    watch: PipelineWatch::new(),
                    fails: 0,
                })
                .collect(),
            home,
            dirs: dirs.to_vec(),
            env,
            glab_told: false,
            cancel: CancellationToken::new(),
        }
    }

    /// El tic `n` de [`run_tick`]: cada 10, un sondeo de cada repositorio, en serie y en orden.
    pub async fn on_tick(&mut self, n: u64, alerts: &AlertStore) {
        if !n.is_multiple_of(PIPELINE_EVERY) {
            return;
        }
        for w in &mut self.repos {
            let (program, args): (&str, [&str; 4]) = match w.repo.forge() {
                Forge::Github => (
                    "gh",
                    [
                        "run",
                        "list",
                        "--limit=10",
                        "--json=databaseId,conclusion,workflowName,headBranch",
                    ],
                ),
                Forge::Gitlab => ("glab", ["ci", "list", "--per-page=10", "--output=json"]),
            };
            let found = match find_in_dirs(program, &self.dirs) {
                // Una ruta que no es UTF-8 no puede ir en el argv: cuenta como si no estuviera.
                Ok(found) => found.iter().find_map(|p| p.to_str()).map(str::to_owned),
                Err(e) => {
                    w.failed(&format!("no se pudo buscar {program}: {e}"), Some(alerts));
                    continue;
                }
            };
            let Some(path) = found else {
                let gitlab = w.repo.forge() == Forge::Gitlab;
                if gitlab && !self.glab_told {
                    self.glab_told = true;
                    alerts.push(Level::Info, "No puedo vigilar gitlab:…: falta glab");
                }
                w.failed(&format!("falta {program}"), (!gitlab).then_some(alerts));
                continue;
            };
            let [verb, list, limit, format] = args;
            let spec = CmdSpec {
                argv: [
                    path.as_str(),
                    verb,
                    list,
                    &format!("--repo={}", w.repo.path()),
                    limit,
                    format,
                ]
                .map(str::to_owned)
                .to_vec(),
                arg0: None,
                pipe: Vec::new(),
                env: CmdEnv::Clean(self.env.clone()),
                workdir: self.home.clone(),
                timeout: PIPELINE_TIMEOUT,
                mode: CmdMode::CaptureUpTo(PIPELINE_OUTPUT),
                read_only: Vec::new(),
            };
            let out = self.runner.run(spec, &self.cancel).await;
            // Sin el error de serde, que puede citar trozos de la salida: solo dónde falló.
            let runs = match poll_failure(&out) {
                Some(why) => Err(why),
                None => parse_runs(w.repo.forge(), &out.stdout).map_err(|e| {
                    format!(
                        "la salida no es la esperada (línea {}, columna {})",
                        e.line(),
                        e.column()
                    )
                }),
            };
            match runs {
                Ok(runs) => {
                    w.polled(runs.len());
                    if let Some(text) = failure_text(w.repo.path(), &w.watch.new_failures(&runs)) {
                        alerts.push(Level::Warn, &text);
                    }
                }
                Err(why) => w.failed(&why, Some(alerts)),
            }
        }
    }
}

/// Como mucho un aviso por repositorio y sondeo (M4 de la G2): una tanda de fallos no echa del
/// almacén los de la batería, el disco o los recordatorios. `gh` y `glab` dan primero lo más nuevo.
fn failure_text(repo: &str, failures: &[Run]) -> Option<String> {
    let newest = failures.first()?;
    let (workflow, repo, branch) = (clip(&newest.workflow), clip(repo), clip(&newest.branch));
    Some(match failures.len() {
        1 => format!("Falló «{workflow}» en {repo} ({branch})"),
        n => format!("Fallaron {n} pipelines en {repo}; el último, «{workflow}» ({branch})"),
    })
}

/// Por qué un sondeo no sirve, en el orden de [`CmdOutput`]; `None` si salió con 0. El stderr de
/// `gh` / `glab` no se registra (M1 de la G2): recortado, una clave a medias escaparía al filtro.
fn poll_failure(out: &CmdOutput) -> Option<String> {
    if let Some(e) = &out.launch_error {
        Some(e.clone())
    } else if out.cancelled {
        Some("cancelado".to_owned())
    } else if out.timed_out {
        Some(format!("plazo de {} s vencido", PIPELINE_TIMEOUT.as_secs()))
    } else if let Some(sig) = out.signal {
        Some(format!("señal {sig}"))
    } else if out.exit_code != Some(0) {
        let code = out
            .exit_code
            .map_or_else(|| "?".to_owned(), |c| c.to_string());
        Some(format!("código {code}"))
    } else if out.discarded_bytes > 0 {
        Some(format!(
            "salida recortada (más de {} KiB)",
            PIPELINE_OUTPUT / 1024
        ))
    } else {
        None
    }
}

/// Lo que `run_tick` le pasa a [`pipeline_branch`]: solo los tics múltiplos de 10. Así, un sondeo
/// largo no funde el tic que toca con los siguientes en el `watch` (M2 de R en la G2).
pub fn send_pipeline_tick(tx: &watch::Sender<u64>, n: u64) {
    if n.is_multiple_of(PIPELINE_EVERY) {
        tx.send_replace(n);
    }
}

/// La rama de los pipelines del `select!` de `serve`: cada tic que llega por `ticks`, un
/// [`PipelineMonitor::on_tick`], en serie. Sin `watch_repos` no hace nada. NO TERMINA NUNCA.
pub async fn pipeline_branch<R: CommandRunner>(
    mut ticks: watch::Receiver<u64>,
    mut monitor: PipelineMonitor<R>,
    alerts: Arc<AlertStore>,
) -> Infallible {
    if !monitor.repos.is_empty() {
        tracing::info!(
            repositorios = monitor.repos.len(),
            "se vigilan los pipelines"
        );
        while ticks.changed().await.is_ok() {
            let n = *ticks.borrow_and_update();
            monitor.on_tick(n, &alerts).await;
        }
    }
    // Sin repositorios, o si se soltara el emisor (vive en `run_tick`, que no termina).
    std::future::pending().await
}
