//! Piezas puras de la segmentación (F3-U02/U03). Por ahora, el anillo de las últimas tramas.

use std::collections::VecDeque;
use std::fmt;

use crate::stt_wire;
use crate::wake::FRAME_SAMPLES;

/// Tramas que guarda el anillo: 10 × 32 ms = 0,32 s de audio previo (F3.1).
const RING_FRAMES: usize = 10;

/// Anillo con las últimas `RING_FRAMES` tramas, de la más antigua a la más reciente.
#[derive(Default)]
pub struct Ring {
    frames: VecDeque<Vec<f32>>,
}

impl fmt::Debug for Ring {
    /// Solo la longitud: las muestras no salen ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ring")
            .field("frames", &self.frames.len())
            .finish_non_exhaustive()
    }
}

impl Ring {
    /// Anillo vacío.
    #[must_use]
    pub fn new() -> Ring {
        Ring {
            frames: VecDeque::with_capacity(RING_FRAMES),
        }
    }

    /// Añade una trama; si ya hay `RING_FRAMES`, descarta la más antigua.
    pub fn push(&mut self, frame: &[f32]) {
        if self.frames.len() == RING_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(frame.to_vec());
    }

    /// Vacía el anillo (al relanzar la captura: el audio de antes de la caída no se mezcla).
    pub fn clear(&mut self) {
        self.frames.clear();
    }

    /// Cuántas tramas hay (0..=`RING_FRAMES`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Sin tramas.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Las tramas guardadas, de la más antigua a la más reciente.
    pub fn iter(&self) -> impl Iterator<Item = &[f32]> {
        self.frames.iter().map(Vec::as_slice)
    }
}

// ---------------------------------------------------------------------------------------------
// Segmentador de frases (F3-U03)
// ---------------------------------------------------------------------------------------------

/// Tramas de silencio seguidas que cierran la frase: 25 × 32 ms = 0,8 s.
pub const SILENCE_FRAMES: usize = 25;
/// Tramas mínimas de una frase (de la primera con voz a la última con voz, ambas incluidas): 13 ×
/// 32 ms = 0,416 s. Con 12 se descarta (0,4 s son 12,5 tramas).
pub const MIN_PHRASE_FRAMES: usize = 13;
/// Tramas máximas de una frase (mismo recuento): 902 × 32 ms ≈ 28,9 s de voz. Con 903 se descarta.
pub const MAX_PHRASE_FRAMES: usize = 902;

// La frase más larga, con su previo y su silencio final, cabe en el protocolo del ayudante de Whisper.
const _: () = assert!(
    (RING_FRAMES + MAX_PHRASE_FRAMES + SILENCE_FRAMES) * FRAME_SAMPLES <= stt_wire::MAX_SAMPLES
);

/// Lo que sale del segmentador.
#[derive(Clone, PartialEq)]
pub enum SegEvent {
    /// Primera trama con voz de una frase nueva.
    SpeechStart,
    /// Frase completa: hasta `RING_FRAMES` tramas previas a la primera con voz, todas las tramas de
    /// ahí hasta la que cierra la frase (incluidas las `SILENCE_FRAMES` de silencio final), en orden.
    Phrase(Vec<f32>),
    /// La frase abierta por el último `SpeechStart` se tiró: demasiado corta o demasiado larga.
    Discarded,
}

impl fmt::Debug for SegEvent {
    /// `Phrase(<n> muestras)`: el audio no sale ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SegEvent::SpeechStart => f.write_str("SpeechStart"),
            SegEvent::Phrase(audio) => write!(f, "Phrase({} muestras)", audio.len()),
            SegEvent::Discarded => f.write_str("Discarded"),
        }
    }
}

/// Segmentador puro: recibe `(trama, es_voz)` y decide dónde empieza y acaba cada frase. No usa
/// reloj ni VAD. Privacidad (RF-02.1c): una frase nunca incluye audio anterior a las
/// `RING_FRAMES` tramas que preceden a su primera trama con voz, y `begin` parte del anillo, así que
/// tampoco anterior a «detección − 10 tramas».
///
/// Tras un `Phrase` o un descarte por corta vuelve a esperar voz, con las últimas tramas como previo.
/// Una frase que supera `MAX_PHRASE_FRAMES` se descarta en cuanto se supera, y el resto de ese
/// discurso se ignora hasta `SILENCE_FRAMES` de silencio seguidas: no abre otra frase a medias.
/// Con [`Segmenter::cutting`] (Meet, R-47) no se descarta: se corta y se sigue.
#[derive(Default)]
pub struct Segmenter {
    state: State,
    /// Las últimas `RING_FRAMES` tramas vistas (el previo de la próxima frase).
    pre: Ring,
    /// Modo «cortar»: al pasar de `MAX_PHRASE_FRAMES` emite lo que lleva en vez de descartarlo.
    cut: bool,
}

#[derive(Default)]
enum State {
    /// Al crearse y tras `reset`: ignora las tramas.
    #[default]
    Inert,
    /// Esperando la primera trama con voz.
    Waiting,
    InPhrase(Open),
    /// Tras una frase demasiado larga: tramas de silencio seguidas vistas hasta ahora.
    Discarding {
        silence: usize,
    },
}

/// Frase abierta: su audio y los recuentos para cerrarla.
struct Open {
    audio: Vec<f32>,
    /// Tramas desde la primera con voz hasta la última con voz, ambas incluidas.
    span: usize,
    /// Tramas de silencio seguidas tras la última con voz.
    silence: usize,
    /// Mínimo de `span` para que valga: `MIN_PHRASE_FRAMES`, o 1 si sigue a un corte (no es ruido
    /// suelto: es el final de un discurso largo).
    min: usize,
}

impl fmt::Debug for Segmenter {
    /// Sin muestras: el audio no sale ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match self.state {
            State::Inert => "Inert",
            State::Waiting => "Waiting",
            State::InPhrase(_) => "InPhrase",
            State::Discarding { .. } => "Discarding",
        };
        f.debug_struct("Segmenter")
            .field("state", &state)
            .field("pre", &self.pre)
            .field("cut", &self.cut)
            .finish()
    }
}

impl Segmenter {
    /// Segmentador inerte: no hace nada hasta `begin`.
    #[must_use]
    pub fn new() -> Segmenter {
        Segmenter::default()
    }

    /// Empieza a escuchar (tras `Wake`): pasa a esperar voz con las tramas del `ring` como previo
    /// (si hay menos de 10, esas; no se inventa audio). Si ya había una frase en curso, la tira.
    pub fn begin(&mut self, ring: &Ring) {
        self.reset();
        self.state = State::Waiting;
        for frame in ring.iter() {
            self.pre.push(frame);
        }
    }

    /// Como [`Segmenter::new`], pero una frase que pasa de `MAX_PHRASE_FRAMES` no se descarta: sale
    /// como `Phrase` con la trama que la supera, y la siguiente empieza en la trama de después, sin
    /// previo (sin solapes). Para Meet (R-47): nada de lo dicho se pierde por largo.
    #[must_use]
    pub fn cutting() -> Segmenter {
        Segmenter {
            cut: true,
            ..Segmenter::default()
        }
    }

    /// Vuelve a inerte y suelta todo el audio guardado; conserva el modo.
    pub fn reset(&mut self) {
        *self = Segmenter {
            cut: self.cut,
            ..Segmenter::default()
        };
    }

    /// Una trama y si el VAD la tomó por voz. `SpeechStart` en la primera con voz de cada frase;
    /// `Phrase` al cumplirse `SILENCE_FRAMES` de silencio seguidas tras una frase válida;
    /// `Discarded` al cerrarse una corta o al superarse `MAX_PHRASE_FRAMES`.
    pub fn push(&mut self, frame: &[f32], voice: bool) -> Option<SegEvent> {
        let (next, event) = match std::mem::take(&mut self.state) {
            State::Inert => return None,
            State::Waiting if voice => {
                let mut audio: Vec<f32> = self.pre.iter().flatten().copied().collect();
                audio.extend_from_slice(frame);
                let open = Open {
                    audio,
                    span: 1,
                    silence: 0,
                    min: MIN_PHRASE_FRAMES,
                };
                (State::InPhrase(open), Some(SegEvent::SpeechStart))
            }
            State::Waiting => (State::Waiting, None),
            State::InPhrase(mut open) => {
                open.audio.extend_from_slice(frame);
                if voice {
                    open.span += open.silence + 1;
                    open.silence = 0;
                    if open.span > MAX_PHRASE_FRAMES && self.cut {
                        let rest = Open {
                            audio: Vec::new(),
                            span: 0,
                            silence: 0,
                            min: 1,
                        };
                        (State::InPhrase(rest), Some(SegEvent::Phrase(open.audio)))
                    } else if open.span > MAX_PHRASE_FRAMES {
                        (State::Discarding { silence: 0 }, Some(SegEvent::Discarded))
                    } else {
                        (State::InPhrase(open), None)
                    }
                } else {
                    open.silence += 1;
                    if open.silence < SILENCE_FRAMES {
                        (State::InPhrase(open), None)
                    } else if open.span >= open.min {
                        (State::Waiting, Some(SegEvent::Phrase(open.audio)))
                    } else if open.span == 0 {
                        // Tras un corte solo vino silencio: no hay nada que emitir ni que descartar.
                        (State::Waiting, None)
                    } else {
                        (State::Waiting, Some(SegEvent::Discarded))
                    }
                }
            }
            State::Discarding { silence } => {
                let silence = if voice { 0 } else { silence + 1 };
                if silence >= SILENCE_FRAMES {
                    (State::Waiting, None)
                } else {
                    (State::Discarding { silence }, None)
                }
            }
        };
        self.state = next;
        self.pre.push(frame);
        event
    }

    /// Fin del audio (la captura terminó o se paró). En modo «cortar», la frase abierta con algo de
    /// voz sale como `Phrase` tal como está: en Meet nada se pierde por acabar a medias. En el modo
    /// normal, o sin frase abierta, `None`. Una frase abierta se cierra y vuelve a esperar voz.
    pub fn finish(&mut self) -> Option<SegEvent> {
        match std::mem::take(&mut self.state) {
            State::InPhrase(open) => {
                self.state = State::Waiting;
                (self.cut && open.span > 0).then_some(SegEvent::Phrase(open.audio))
            }
            other => {
                self.state = other;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trama de 4 muestras con el valor `v` (el tamaño no importa al anillo).
    fn frame(v: f32) -> Vec<f32> {
        vec![v; 4]
    }

    fn firsts(r: &Ring) -> Vec<f32> {
        r.iter().map(|f| f[0]).collect()
    }

    #[test]
    fn vacio_al_crearse() {
        let r = Ring::new();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
        assert_eq!(r.iter().count(), 0);
    }

    #[test]
    fn con_menos_de_10_guarda_las_que_hay_en_orden() {
        let mut r = Ring::new();
        for i in 0..3 {
            r.push(&frame(i as f32));
        }
        assert_eq!(r.len(), 3);
        assert_eq!(firsts(&r), vec![0.0, 1.0, 2.0]);
    }

    #[test]
    fn con_exactamente_10_guarda_las_10() {
        let mut r = Ring::new();
        for i in 0..RING_FRAMES {
            r.push(&frame(i as f32));
        }
        assert_eq!(r.len(), RING_FRAMES);
        assert_eq!(firsts(&r)[0], 0.0);
    }

    #[test]
    fn con_mas_de_10_guarda_las_10_ultimas_en_orden() {
        let mut r = Ring::new();
        for i in 0..25 {
            r.push(&frame(i as f32));
        }
        assert_eq!(r.len(), 10);
        let want: Vec<f32> = (15..25).map(|i| i as f32).collect();
        assert_eq!(firsts(&r), want);
    }

    #[test]
    fn push_copia_la_trama_completa() {
        let mut r = Ring::new();
        r.push(&[0.5, -0.5, 0.25]);
        assert_eq!(r.iter().next(), Some(&[0.5, -0.5, 0.25][..]));
    }

    #[test]
    fn clear_lo_vacia_y_se_puede_seguir_usando() {
        let mut r = Ring::new();
        for i in 0..5 {
            r.push(&frame(i as f32));
        }
        r.clear();
        assert!(r.is_empty());
        r.push(&frame(9.0));
        assert_eq!(firsts(&r), vec![9.0]);
    }

    #[test]
    fn debug_solo_muestra_la_longitud() {
        let mut r = Ring::new();
        r.push(&[0.123_456, 0.654_321]);
        let shown = format!("{r:?}");
        assert!(shown.contains("frames: 1"), "{shown}");
        assert!(
            !shown.contains("0.123") && !shown.contains("0.654"),
            "{shown}"
        );
    }

    // ---- Segmenter (F3-U03) ----

    /// Trama de 4 muestras con el índice global `i` (sirve para saber de dónde sale cada muestra).
    fn fr(i: usize) -> Vec<f32> {
        vec![i as f32; 4]
    }

    /// Audio plano de las tramas `a..=b`.
    fn flat(a: usize, b: usize) -> Vec<f32> {
        (a..=b).flat_map(fr).collect()
    }

    /// Anillo con las tramas `a..=b` (si son más de 10, quedan las últimas).
    fn ring_of(a: usize, b: usize) -> Ring {
        let mut r = Ring::new();
        for i in a..=b {
            r.push(&fr(i));
        }
        r
    }

    /// `(es_voz, cuántas)` expandido a una tabla de `bool`.
    fn table(parts: &[(bool, usize)]) -> Vec<bool> {
        parts
            .iter()
            .flat_map(|&(v, n)| std::iter::repeat_n(v, n))
            .collect()
    }

    /// Alimenta la tabla desde la trama global `from`; devuelve `(índice, evento)` de cada evento.
    fn run(seg: &mut Segmenter, from: usize, voice: &[bool]) -> Vec<(usize, SegEvent)> {
        voice
            .iter()
            .enumerate()
            .filter_map(|(k, &v)| seg.push(&fr(from + k), v).map(|e| (from + k, e)))
            .collect()
    }

    fn started(ring: &Ring) -> Segmenter {
        let mut seg = Segmenter::new();
        seg.begin(ring);
        seg
    }

    fn phrases(events: &[(usize, SegEvent)]) -> Vec<&Vec<f32>> {
        events
            .iter()
            .filter_map(|(_, e)| match e {
                SegEvent::Phrase(a) => Some(a),
                SegEvent::SpeechStart | SegEvent::Discarded => None,
            })
            .collect()
    }

    #[test]
    fn constantes_del_plan() {
        assert_eq!(SILENCE_FRAMES, 25); // 0,8 s
        assert_eq!(MIN_PHRASE_FRAMES, 13); // 0,4 s son 12,5 tramas
        assert_eq!(MAX_PHRASE_FRAMES, 902); // ~28,9 s: con previo y silencio cabe en MAX_SAMPLES
        assert_eq!(
            (RING_FRAMES + MAX_PHRASE_FRAMES + SILENCE_FRAMES) * FRAME_SAMPLES,
            479_744
        );
    }

    #[test]
    fn inerte_al_crearse_ignora_las_tramas() {
        let mut seg = Segmenter::new();
        let t = table(&[(true, 20), (false, 30)]);
        assert_eq!(run(&mut seg, 0, &t), vec![]);
    }

    #[test]
    fn con_voz_desde_la_primera_trama_la_frase_empieza_10_tramas_antes() {
        // Detección en la trama 9: el anillo tiene 0..=9; la voz arranca en la 10.
        let mut seg = started(&ring_of(0, 9));
        let t = table(&[(true, 20), (false, 25)]);
        let ev = run(&mut seg, 10, &t);
        assert_eq!(
            ev,
            vec![
                (10, SegEvent::SpeechStart),
                (54, SegEvent::Phrase(flat(0, 54)))
            ]
        );
    }

    #[test]
    fn el_anillo_solo_aporta_sus_10_ultimas_tramas() {
        // Anillo lleno que viene de 0..=24: solo quedan 15..=24.
        let mut seg = started(&ring_of(0, 24));
        let ev = run(&mut seg, 25, &table(&[(true, 15), (false, 25)]));
        assert_eq!(ev[1], (64, SegEvent::Phrase(flat(15, 64))));
    }

    #[test]
    fn con_el_anillo_a_medio_llenar_no_se_inventa_audio() {
        let mut seg = started(&ring_of(0, 3)); // 4 tramas
        let ev = run(&mut seg, 4, &table(&[(true, 15), (false, 25)]));
        assert_eq!(ev[1], (43, SegEvent::Phrase(flat(0, 43))));
    }

    #[test]
    fn con_el_anillo_vacio_la_frase_empieza_en_la_primera_con_voz() {
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 15), (false, 25)]));
        assert_eq!(
            ev,
            vec![
                (0, SegEvent::SpeechStart),
                (39, SegEvent::Phrase(flat(0, 39)))
            ]
        );
    }

    #[test]
    fn el_silencio_previo_a_la_voz_rueda_y_no_arrastra_audio_antiguo() {
        let mut seg = started(&ring_of(0, 9));
        // 20 tramas de silencio (10..=29), voz 30..=44, silencio 45..=69.
        let ev = run(
            &mut seg,
            10,
            &table(&[(false, 20), (true, 15), (false, 25)]),
        );
        assert_eq!(
            ev,
            vec![
                (30, SegEvent::SpeechStart),
                (69, SegEvent::Phrase(flat(20, 69)))
            ]
        );
    }

    #[test]
    fn con_24_tramas_de_silencio_no_cierran_la_frase_y_25_si() {
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 20), (false, 24)]));
        assert_eq!(ev, vec![(0, SegEvent::SpeechStart)], "con 24 sigue abierta");
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 20), (false, 25)]));
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[1].0, 44, "cierra justo en la 25.ª trama de silencio");
    }

    #[test]
    fn la_voz_tras_24_de_silencio_sigue_en_la_misma_frase() {
        let mut seg = started(&Ring::new());
        let t = table(&[(true, 10), (false, 24), (true, 10), (false, 25)]);
        let ev = run(&mut seg, 0, &t);
        assert_eq!(
            ev,
            vec![
                (0, SegEvent::SpeechStart),
                (68, SegEvent::Phrase(flat(0, 68)))
            ]
        );
    }

    #[test]
    fn con_12_tramas_de_voz_se_descartan_y_13_no() {
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 12), (false, 25)]));
        assert_eq!(
            ev,
            vec![(0, SegEvent::SpeechStart), (36, SegEvent::Discarded)],
            "sin Phrase y con su descarte al cerrarse"
        );
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 13), (false, 25)]));
        assert_eq!(phrases(&ev).len(), 1);
    }

    #[test]
    fn los_huecos_internos_cuentan_para_la_duracion_minima() {
        // Voz 6, silencio 3, voz 6: de la primera a la última con voz hay 15 tramas.
        let mut seg = started(&Ring::new());
        let t = table(&[(true, 6), (false, 3), (true, 6), (false, 25)]);
        assert_eq!(phrases(&run(&mut seg, 0, &t)).len(), 1);
    }

    #[test]
    fn tras_descartar_una_frase_corta_se_puede_oir_otra() {
        let mut seg = started(&Ring::new());
        let t = table(&[(true, 5), (false, 25), (true, 20), (false, 25)]);
        let ev = run(&mut seg, 0, &t);
        assert_eq!(ev.len(), 4, "{ev:?}"); // Start, Discarded, Start, Phrase
        assert_eq!(ev[1], (29, SegEvent::Discarded));
        assert_eq!(ev[2], (30, SegEvent::SpeechStart));
        assert_eq!(ev[3], (74, SegEvent::Phrase(flat(20, 74))));
    }

    #[test]
    fn con_902_tramas_valen_y_903_se_descartan_en_cuanto_se_superan() {
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 902), (false, 25)]));
        let p = phrases(&ev);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].len(), (902 + 25) * 4);
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 903), (false, 25)]));
        assert_eq!(
            ev,
            vec![(0, SegEvent::SpeechStart), (902, SegEvent::Discarded)],
            "se descarta en la 903.ª, sin esperar al silencio"
        );
    }

    #[test]
    fn tras_superar_el_maximo_el_resto_del_discurso_no_abre_otra_frase() {
        for n in [960, 1_000] {
            let mut seg = started(&Ring::new());
            let ev = run(&mut seg, 0, &table(&[(true, n), (false, 25)]));
            assert_eq!(
                ev,
                vec![(0, SegEvent::SpeechStart), (902, SegEvent::Discarded)],
                "{n} tramas: ni Phrase ni otro SpeechStart"
            );
        }
    }

    #[test]
    fn tras_descartar_una_larga_hacen_falta_25_de_silencio_para_volver_a_oir() {
        // 903 de voz (descarte), 24 de silencio y voz: sigue en el mismo discurso, no abre frase.
        let mut seg = started(&Ring::new());
        let t = table(&[(true, 903), (false, 24), (true, 20), (false, 25)]);
        let ev = run(&mut seg, 0, &t);
        assert_eq!(ev.len(), 2, "{ev:?}");
        // Con 25 de silencio sí vuelve a esperar voz, y la frase nueva sale entera.
        let mut seg = started(&Ring::new());
        let t = table(&[(true, 903), (false, 25), (true, 20), (false, 25)]);
        let ev = run(&mut seg, 0, &t);
        assert_eq!(ev[2], (928, SegEvent::SpeechStart));
        assert_eq!(ev[3], (972, SegEvent::Phrase(flat(918, 972))));
    }

    #[test]
    fn dos_frases_seguidas_salen_cada_una_con_su_audio() {
        let mut seg = started(&Ring::new());
        let t = table(&[(true, 15), (false, 25), (true, 15), (false, 25)]);
        let ev = run(&mut seg, 0, &t);
        assert_eq!(
            ev,
            vec![
                (0, SegEvent::SpeechStart),
                (39, SegEvent::Phrase(flat(0, 39))),
                (40, SegEvent::SpeechStart),
                // 10 tramas previas a la primera con voz (la 40): 30..=39.
                (79, SegEvent::Phrase(flat(30, 79))),
            ]
        );
    }

    #[test]
    fn reset_deja_inerte_y_suelta_el_audio() {
        let mut seg = started(&Ring::new());
        assert_eq!(run(&mut seg, 0, &table(&[(true, 10)])).len(), 1);
        seg.reset();
        assert_eq!(
            run(&mut seg, 10, &table(&[(true, 10), (false, 25)])),
            vec![]
        );
        // Tras `begin` empieza de cero: nada de lo anterior al reset.
        seg.begin(&Ring::new());
        let ev = run(&mut seg, 100, &table(&[(true, 15), (false, 25)]));
        assert_eq!(ev[1], (139, SegEvent::Phrase(flat(100, 139))));
    }

    #[test]
    fn begin_en_mitad_de_una_frase_la_tira() {
        let mut seg = started(&Ring::new());
        assert_eq!(run(&mut seg, 0, &table(&[(true, 10)])).len(), 1);
        seg.begin(&ring_of(50, 59));
        let ev = run(&mut seg, 60, &table(&[(true, 15), (false, 25)]));
        assert_eq!(ev[0], (60, SegEvent::SpeechStart));
        assert_eq!(ev[1], (99, SegEvent::Phrase(flat(50, 99))));
    }

    #[test]
    fn debug_no_muestra_muestras() {
        let mut seg = started(&Ring::new());
        seg.push(&[0.123_456; 4], true);
        let shown = format!("{seg:?}");
        assert!(!shown.contains("0.123"), "{shown}");
        assert!(shown.contains("InPhrase"), "{shown}");
    }

    #[test]
    fn debug_del_evento_da_las_muestras_y_no_su_valor() {
        let shown = format!("{:?}", SegEvent::Phrase(vec![0.123_456; 3]));
        assert_eq!(shown, "Phrase(3 muestras)");
        assert_eq!(format!("{:?}", SegEvent::Discarded), "Discarded");
    }

    /// Generador congruencial determinista (sin crates).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % below
        }
    }

    #[test]
    fn ninguna_frase_empieza_antes_de_deteccion_menos_10_tramas() {
        let mut rng = Lcg(0x5EED);
        let mut total_phrases = 0;
        for _ in 0..300 {
            // `n` tramas ya alimentadas al anillo (0..=25); la detección fue en la n-1.
            let n = rng.next(26) as usize;
            let mut ring = Ring::new();
            for i in 0..n {
                ring.push(&fr(i));
            }
            let mut voice = Vec::new();
            let mut state = rng.next(2) == 0;
            while voice.len() < 400 {
                voice.extend(std::iter::repeat_n(state, rng.next(40) as usize + 1));
                state = !state;
            }
            let mut seg = started(&ring);
            let ev = run(&mut seg, n, &voice);
            let mut last_start = None;
            for (at, e) in &ev {
                match e {
                    SegEvent::SpeechStart => last_start = Some(*at),
                    SegEvent::Discarded => {}
                    SegEvent::Phrase(audio) => {
                        total_phrases += 1;
                        let v = last_start.expect("toda frase va tras un SpeechStart");
                        let first = audio[0] as usize;
                        assert!(
                            first >= n.saturating_sub(RING_FRAMES),
                            "n={n} first={first}"
                        );
                        assert_eq!(first, v.saturating_sub(RING_FRAMES), "n={n} v={v}");
                        // Contigua y sin repetir: las tramas van de `first` hasta la que cierra.
                        assert_eq!(audio, &flat(first, *at), "n={n}");
                    }
                }
            }
        }
        assert!(
            total_phrases > 50,
            "el generador debe dar frases: {total_phrases}"
        );
    }

    // ---- Segmenter::cutting (F5-U07, R-47) ----

    /// Un segmentador «cortar» ya en marcha y con el anillo vacío, como lo usa el canal de Meet.
    fn cutting_started() -> Segmenter {
        let mut seg = Segmenter::cutting();
        seg.begin(&Ring::new());
        seg
    }

    #[test]
    fn cutting_corta_al_pasar_del_maximo_sin_descartar() {
        // (tramas de voz seguidas, Phrase esperadas): 952 = MAX + 50; 1854 corta dos veces.
        for (n, expected) in [(952, 2), (1_854, 3)] {
            let mut seg = cutting_started();
            let ev = run(&mut seg, 0, &table(&[(true, n), (false, 25)]));
            assert!(
                !ev.iter().any(|(_, e)| *e == SegEvent::Discarded),
                "n={n}: cutting no descarta: {ev:?}"
            );
            let p = phrases(&ev);
            assert_eq!(p.len(), expected, "n={n}");
            // Sin pérdida ni solapes: las frases, una tras otra, son todo el audio alimentado.
            let all: Vec<f32> = p.iter().flat_map(|a| a.iter().copied()).collect();
            assert_eq!(all, flat(0, n + 24), "n={n}");
            // Cada frase cabe en la cota que asegura el `const` de arriba (y con ella, en MAX_SAMPLES).
            for a in &p {
                assert!(
                    a.len() / 4 <= RING_FRAMES + MAX_PHRASE_FRAMES + SILENCE_FRAMES,
                    "n={n}"
                );
            }
        }
    }

    #[test]
    fn cutting_emite_la_primera_frase_justo_al_pasar_del_maximo() {
        let mut seg = cutting_started();
        let ev = run(&mut seg, 0, &table(&[(true, 952), (false, 25)]));
        let cuts: Vec<usize> = ev
            .iter()
            .filter(|(_, e)| matches!(e, SegEvent::Phrase(_)))
            .map(|(at, _)| *at)
            .collect();
        // La trama 902 (la 903.ª) es la que supera MAX; la segunda cierra con el silencio.
        assert_eq!(cuts, vec![902, 976]);
        assert_eq!(ev[0], (0, SegEvent::SpeechStart));
        assert_eq!(ev[1], (902, SegEvent::Phrase(flat(0, 902))));
    }

    #[test]
    fn cutting_con_exactamente_el_maximo_no_corta() {
        let mut seg = cutting_started();
        let ev = run(&mut seg, 0, &table(&[(true, 902), (false, 25)]));
        assert_eq!(phrases(&ev).len(), 1);
        assert_eq!(ev.last(), Some(&(926, SegEvent::Phrase(flat(0, 926)))));
    }

    #[test]
    fn cutting_no_tira_la_cola_corta_ni_descarta_un_corte_sin_voz_detras() {
        // 905: la cola tras el corte son 2 tramas de voz (< MIN) y aun así sale entera.
        let mut seg = cutting_started();
        let ev = run(&mut seg, 0, &table(&[(true, 905), (false, 25)]));
        assert_eq!(ev.last(), Some(&(929, SegEvent::Phrase(flat(903, 929)))));
        // 903: tras el corte solo hay silencio; ni frase vacía ni `Discarded`.
        let mut seg = cutting_started();
        let ev = run(&mut seg, 0, &table(&[(true, 903), (false, 25)]));
        assert_eq!(
            ev,
            vec![
                (0, SegEvent::SpeechStart),
                (902, SegEvent::Phrase(flat(0, 902)))
            ]
        );
    }

    #[test]
    fn cutting_con_anillo_previo_corta_sin_huecos_y_cabe() {
        // Voz corta, silencio y una voz larga: la larga arranca con 10 tramas previas del anillo.
        let mut seg = cutting_started();
        let ev = run(
            &mut seg,
            0,
            &table(&[
                (false, 15),
                (true, 20),
                (false, 30),
                (true, 1_000),
                (false, 25),
            ]),
        );
        let p = phrases(&ev);
        assert_eq!(
            p,
            vec![&flat(5, 59), &flat(55, 967), &flat(968, 1_089)],
            "previo, corte y resto sin huecos"
        );
        for a in &p {
            let frames = a.len() / 4;
            assert!(
                frames <= RING_FRAMES + MAX_PHRASE_FRAMES + SILENCE_FRAMES,
                "{frames}"
            );
            assert!(frames * FRAME_SAMPLES <= stt_wire::MAX_SAMPLES, "{frames}");
        }
    }

    #[test]
    fn finish_en_modo_cortar_emite_la_frase_abierta_tal_cual() {
        // Voz hasta la última trama, sin el silencio que la cierra.
        let mut seg = cutting_started();
        let ev = run(&mut seg, 0, &table(&[(false, 3), (true, 5), (false, 2)]));
        assert_eq!(ev, vec![(3, SegEvent::SpeechStart)]);
        assert_eq!(seg.finish(), Some(SegEvent::Phrase(flat(0, 9))));
        assert_eq!(seg.finish(), None, "ya no queda nada");
        // Y sigue oyendo.
        let ev = run(&mut seg, 10, &table(&[(true, 13), (false, 25)]));
        assert_eq!(phrases(&ev).len(), 1);
    }

    #[test]
    fn finish_sin_frase_tras_un_corte_sin_voz_o_en_modo_normal_no_da_nada() {
        let mut seg = cutting_started();
        assert_eq!(seg.finish(), None, "esperando voz");
        // Justo tras un corte: abierta, pero sin voz detrás.
        let mut seg = cutting_started();
        let ev = run(&mut seg, 0, &table(&[(true, 903), (false, 3)]));
        assert_eq!(phrases(&ev).len(), 1);
        assert_eq!(seg.finish(), None);
        // El modo de la voz no cambia: una frase a medias no sale.
        let mut seg = started(&Ring::new());
        run(&mut seg, 0, &table(&[(true, 20)]));
        assert_eq!(seg.finish(), None);
    }

    #[test]
    fn new_sigue_descartando_la_frase_larga() {
        let mut seg = started(&Ring::new());
        let ev = run(&mut seg, 0, &table(&[(true, 952), (false, 25)]));
        assert_eq!(
            ev,
            vec![(0, SegEvent::SpeechStart), (902, SegEvent::Discarded)]
        );
    }
}
