-- Esquema v1 de la base de datos de Dayana (docs/arquitectura.md §9). Fechas: ISO-8601 UTC en TEXT.
-- Solo añadir (CLAUDE.md §9, RF-08.3): los triggers *_no_replace existen porque REPLACE borra la fila
-- en conflicto sin disparar los triggers DELETE (recursive_triggers está OFF).
-- `CHECK (id > 0)`: en un BEFORE INSERT sin id explícito NEW.id vale -1; así nunca coincide con una fila.

CREATE TABLE sessions (
    id             INTEGER PRIMARY KEY CHECK (id > 0),
    started_at     TEXT NOT NULL,
    ended_at       TEXT,
    channel        TEXT NOT NULL CHECK (channel IN ('voice', 'text', 'meet_summary', 'compaction')),
    system_prompt  TEXT NOT NULL,
    tools_json     TEXT NOT NULL CHECK (json_valid(tools_json)),
    compacted_from INTEGER REFERENCES sessions(id)
);

-- Prompt y herramientas congelados por sesión: solo se puede escribir `ended_at`. Se compara
-- NEW con OLD porque `UPDATE OF id` no se dispara con `SET rowid`/`oid`, aunque sean alias de `id`.
CREATE TRIGGER sessions_frozen BEFORE UPDATE ON sessions
WHEN NEW.id IS NOT OLD.id
  OR NEW.started_at IS NOT OLD.started_at
  OR NEW.channel IS NOT OLD.channel
  OR NEW.system_prompt IS NOT OLD.system_prompt
  OR NEW.tools_json IS NOT OLD.tools_json
  OR NEW.compacted_from IS NOT OLD.compacted_from
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
CREATE TRIGGER sessions_no_delete BEFORE DELETE ON sessions
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
CREATE TRIGGER sessions_no_replace BEFORE INSERT ON sessions
WHEN EXISTS (SELECT 1 FROM sessions WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;

CREATE TABLE turns (
    id              INTEGER PRIMARY KEY CHECK (id > 0),
    session_id      INTEGER NOT NULL REFERENCES sessions(id),
    seq             INTEGER NOT NULL,
    role            TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'tool')),
    parts_json      TEXT NOT NULL CHECK (json_valid(parts_json)),
    native_provider TEXT,
    native_model    TEXT,
    native_json     TEXT CHECK (native_json IS NULL OR json_valid(native_json)),
    created_at      TEXT NOT NULL,
    UNIQUE (session_id, seq),
    -- Lo nativo va entero o no va: sin las tres piezas no se puede reenviar al mismo proveedor.
    CHECK ((native_provider IS NULL) = (native_model IS NULL)
       AND (native_model IS NULL) = (native_json IS NULL))
);

CREATE TRIGGER turns_no_update BEFORE UPDATE ON turns
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
CREATE TRIGGER turns_no_delete BEFORE DELETE ON turns
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
CREATE TRIGGER turns_no_replace BEFORE INSERT ON turns
WHEN EXISTS (SELECT 1 FROM turns
             WHERE id = NEW.id OR (session_id = NEW.session_id AND seq = NEW.seq))
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;

CREATE TABLE notes (
    id         INTEGER PRIMARY KEY,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    title      TEXT NOT NULL,
    body       TEXT NOT NULL,
    remind_at  TEXT,
    reminded   INTEGER NOT NULL DEFAULT 0 CHECK (reminded IN (0, 1)),
    source     TEXT NOT NULL CHECK (source IN ('voice', 'window', 'meet')),
    about_user INTEGER NOT NULL DEFAULT 0 CHECK (about_user IN (0, 1))
);

-- Una fila por acción con su estado final (arquitectura §5.5).
CREATE TABLE actions (
    id          INTEGER PRIMARY KEY CHECK (id > 0),
    ts          TEXT NOT NULL,
    session_id  INTEGER,
    tool        TEXT NOT NULL,
    summary     TEXT NOT NULL,
    detail_json TEXT,
    risk        TEXT NOT NULL,
    approval    TEXT NOT NULL CHECK (approval IN ('no_requerida', 'aprobada', 'rechazada', 'caducada', 'cancelada')),
    approved_by TEXT,
    outcome     TEXT NOT NULL CHECK (outcome IN ('ok', 'error', 'cancelada', 'no_ejecutada', 'auth_cancelada')),
    exit_code   INTEGER,
    duration_ms INTEGER
);

CREATE TRIGGER actions_no_update BEFORE UPDATE ON actions
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
CREATE TRIGGER actions_no_delete BEFORE DELETE ON actions
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
CREATE TRIGGER actions_no_replace BEFORE INSERT ON actions
WHEN EXISTS (SELECT 1 FROM actions WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'solo añadir'); END;
