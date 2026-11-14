// Lógica pura de la isla: sin GNOME, para poder probarla con `gjs -m` (tests/model.test.js).

const LABELS = {
    idle: 'Dayana',
    listening: 'Escuchando',
    thinking: 'Pensando',
    approval: 'Esperando aprobación',
    speaking: 'Hablando',
    muted: 'Silenciada',
    paused_locked: 'En pausa',
    deaf: 'Micrófono sin audio',
};

// `now` forma parte del contrato de F4.4; U03 lo usa para la caducidad de la aprobación.
// `busError`: no se pudo crear el proxy D-Bus. `state` null: hay dueño pero aún no llegó `State`.
export function viewFor({state, owner, busError}, _now) {
    if (busError)
        return {label: 'Sin conexión con el bus', cssClass: 'dayana-bus-error'};
    if (owner === null || owner === undefined)
        return {label: 'Desconectada', cssClass: 'dayana-disconnected'};
    if (state === null)
        return {label: 'Conectando…', cssClass: 'dayana-connecting'};
    // hasOwn: un estado como «toString» no debe salir del prototipo; el valor viene del bus.
    if (typeof state !== 'string' || !Object.hasOwn(LABELS, state))
        return {label: 'Estado desconocido', cssClass: 'dayana-unknown', unknown: true};
    return {label: LABELS[state], cssClass: `dayana-${state.replaceAll('_', '-')}`};
}
