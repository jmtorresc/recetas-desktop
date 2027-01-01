//! Lo que se está cocinando: los tiempos de cada paso, por dónde va cada receta y los temporizadores. No
//! sale del equipo y va con la copia local, así que se borra con ella.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::model::{RecipeSummary, Step};
use crate::scale::{group, is_one, pattern, value_of};
use crate::store::Store;

// ---- Los tiempos de un paso --------------------------------------------------------------------

const MINUTE: f64 = 60.0;
const HOUR: f64 = 60.0 * MINUTE;
const QUARTER: f64 = 15.0 * MINUTE;
const SHORTEST: f64 = 5.0;
/// «Dejar 48 horas en la nevera» no es para una cuenta atrás.
const LONGEST: f64 = 12.0 * HOUR;

/// «15 min», «de 10 a 15minutos», «1 hora y media», «1 h 20 min», «tres cuartos de hora»… Los minutos
/// sueltos solo se suman tras las horas: «30 minutos y 10 minutos en la olla rápida» son dos tiempos.
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"(?i)(?<![\p{L}0-9.,/])(?:",
        r"(?:(un|tres)\s+)?cuartos?\s+de\s+hora|",
        r"(NUMBER)(?:\s*(?:-|–|a|o|ó|u|y)\s*(NUMBER))?\s*(?:de\s+)?",
        r"(min(?:ut[oe])?s?|mn|h(?:oras?|ours?|rs?)?|seg(?:undo)?s?|sec(?:ond)?s?)(?!\p{L})",
        r"(?:(?<=h|hr|hrs|hora|horas|hour|hours)",
        r"(?:\s+y\s+(media|cuarto)(?!\p{L})|\s*(?:y\s+)?([0-9]+)\s*min(?:ut[oe])?s?(?!\p{L})))?",
        r")"
    ))
});

impl Step {
    /// Los tiempos del paso, en segundos: el que tenga apuntado o, si no, los que diga el texto. De «20 ó
    /// 25 minutos», 20: es mejor ir a mirarlo antes que después.
    pub fn times(&self) -> Vec<u32> {
        self.timer_seconds.map_or_else(|| times_in(&self.text), |seconds| vec![seconds])
    }
}

fn times_in(text: &str) -> Vec<u32> {
    let mut times = Vec::new();
    for found in TIME.captures_iter(text).map_while(std::result::Result::ok) {
        let part = |index| group(&found, index).to_lowercase();
        let amounts = [part(2), part(3)];
        let amount = amounts.iter().filter(|written| !written.is_empty()).map(|written| value_of(written));
        let amount = amount.reduce(f64::min).unwrap_or(0.0);
        let seconds = match part(4).chars().next() {
            None => QUARTER * if part(1) == "tres" { 3.0 } else { 1.0 },
            Some('h') => {
                let rest = match part(5).as_str() {
                    "cuarto" => QUARTER,
                    "media" => 2.0 * QUARTER,
                    _ => part(6).parse().unwrap_or(0.0) * MINUTE,
                };
                amount * HOUR + rest
            }
            Some('m') => amount * MINUTE,
            Some(_) => amount,
        };
        if (SHORTEST..=LONGEST).contains(&seconds) {
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "entre SHORTEST y LONGEST")]
            let seconds = seconds.round() as u32;
            if !times.contains(&seconds) {
                times.push(seconds);
            }
        }
    }
    times
}

// ---- Por dónde va una receta -------------------------------------------------------------------

/// Pasado este tiempo sin tocarla, la próxima vez se empieza de cero.
const EXPIRES_MS: i64 = 12 * 60 * 60 * 1000;

/// Por cuánto se multiplican las cantidades y los ingredientes y pasos ya hechos. Vale para una versión de
/// la receta: en otra, las líneas ya no son las mismas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    version: u32,
    at: i64,
    pub factor: f64,
    pub done: BTreeSet<String>,
}

impl Default for Progress {
    fn default() -> Self {
        Progress { version: 0, at: 0, factor: 1.0, done: BTreeSet::new() }
    }
}

// ---- Los temporizadores ------------------------------------------------------------------------

const MINUTE_MS: i64 = 60 * 1000;
/// Los que nadie atendió hace más de esto se olvidan.
const FORGOTTEN_MS: i64 = 60 * MINUTE_MS;

/// Una cuenta atrás en marcha, o ya acabada y sin atender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepTimer {
    pub recipe_id: String,
    /// El título de la receta, para decir de cuál es.
    pub title: String,
    pub step_id: String,
    /// El número del paso, desde 1.
    pub step: u32,
    pub seconds: u32,
    /// Milisegundos desde 1970: sigue contando con la aplicación cerrada o el equipo suspendido.
    pub ends_at: i64,
}

impl StepTimer {
    /// Solo puede haber uno de cada tiempo en cada paso.
    pub fn id(&self) -> String {
        format!("{}/{}", self.step_id, self.seconds)
    }

    /// Los segundos que faltan, hacia arriba; 0 cuando ha acabado.
    pub fn left(&self, now: i64) -> u32 {
        u32::try_from((self.ends_at - now + 999) / 1000).unwrap_or(0)
    }
}

/// Los temporizadores, en el orden en que acaban.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timers(Vec<StepTimer>);

impl Timers {
    pub fn all(&self) -> &[StepTimer] {
        &self.0
    }

    pub fn get(&self, id: &str) -> Option<&StepTimer> {
        self.0.iter().find(|timer| timer.id() == id)
    }

    /// Si queda alguno por sonar.
    pub fn any_running(&self, now: i64) -> bool {
        self.0.iter().any(|timer| timer.left(now) > 0)
    }

    pub fn start(&mut self, timer: StepTimer) {
        self.stop(&timer.id());
        self.0.push(timer);
        self.0.sort_by_key(|timer| timer.ends_at);
    }

    /// Un minuto más, desde ahora si ya había acabado.
    pub fn extend(&mut self, id: &str, now: i64) {
        if let Some(mut timer) = self.get(id).cloned() {
            timer.ends_at = timer.ends_at.max(now) + MINUTE_MS;
            self.start(timer);
        }
    }

    pub fn stop(&mut self, id: &str) {
        self.0.retain(|timer| timer.id() != id);
    }
}

// ---- Lo que se guarda --------------------------------------------------------------------------

const PROGRESS: &str = "progress";
const TIMERS: &str = "timers";

pub struct Kitchen(Arc<Store>);

/// Milisegundos desde 1970.
pub fn now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

impl Kitchen {
    pub fn new(store: Arc<Store>) -> Kitchen {
        Kitchen(store)
    }

    pub fn progress(&self, recipe: &RecipeSummary, now: i64) -> Result<Progress> {
        let saved = self.recent(now)?.remove(&recipe.id).filter(|progress| progress.version == recipe.version);
        Ok(saved.unwrap_or_default())
    }

    pub fn save_progress(&self, recipe: &RecipeSummary, progress: &Progress, now: i64) -> Result<()> {
        let mut all = self.recent(now)?;
        if progress.done.is_empty() && is_one(progress.factor) {
            all.remove(&recipe.id);
        } else {
            all.insert(recipe.id.clone(), Progress { version: recipe.version, at: now, ..progress.clone() });
        }
        self.0.save_document(PROGRESS, &serde_json::to_value(all)?, None)
    }

    fn recent(&self, now: i64) -> Result<BTreeMap<String, Progress>> {
        let mut all: BTreeMap<String, Progress> = self.0.document(PROGRESS)?.unwrap_or_default();
        all.retain(|_, progress| now - progress.at < EXPIRES_MS);
        Ok(all)
    }

    pub fn timers(&self, now: i64) -> Result<Timers> {
        let mut timers: Timers = self.0.document(TIMERS)?.unwrap_or_default();
        timers.0.retain(|timer| timer.ends_at > now - FORGOTTEN_MS);
        Ok(timers)
    }

    pub fn save_timers(&self, timers: &Timers) -> Result<()> {
        self.0.save_document(TIMERS, &serde_json::to_value(timers)?, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::recipe as whole;

    fn step(text: &str, timer_seconds: Option<u32>) -> Step {
        Step { id: "s".into(), text: text.into(), timer_seconds }
    }

    /// Escritos como en las recetas del Access, y los mismos que prueba Android.
    #[test]
    fn reads_the_times_of_a_step_from_its_text() {
        let cases: [(&str, &[u32]); 18] = [
            ("Horno a 150º, precalentado durante 45 minutos.", &[45 * 60]),
            ("Hornear durante 20 ó 25 min", &[20 * 60]),
            ("Freír durante 25 ó 20 min", &[20 * 60]),
            ("Horno precalentado de 10 a 15minutos", &[10 * 60]),
            ("Al máximo de presión 3-5 min", &[3 * 60]),
            ("Meter en el horno ½ hora", &[30 * 60]),
            ("Con el perejil durante media hora", &[30 * 60]),
            ("Cocer 1 o 1 1/4 horas", &[60 * 60]),
            ("Cocer 1 1/4 horas", &[75 * 60]),
            ("Dejar reposar una hora y media.", &[90 * 60]),
            ("Cocer 1 h 20 min", &[80 * 60]),
            ("Dejar tres cuartos de hora", &[45 * 60]),
            ("Dejar un cuarto de hora", &[15 * 60]),
            ("Remover 30 segundos", &[30]),
            ("Dejar 1 hora y cuarto", &[75 * 60]),
            ("En la olla normal durante 30 minutos y 10 minutos en la rápida", &[30 * 60, 10 * 60]),
            ("Dorar 10 minutos por un lado y 40 minutos por el otro, y otros 40 minutos", &[10 * 60, 40 * 60]),
            ("Bake for 1 hour, then 20 minutes", &[60 * 60, 20 * 60]),
        ];
        for (text, expected) in cases {
            assert_eq!(step(text, None).times(), expected, "{text}");
        }
    }

    #[test]
    fn what_is_not_a_time_does_not_look_like_one() {
        for text in [
            "Cocer unos minutos",
            "Dejar en la nevera unas horas",
            "Servir a la hora de comer",
            "Dejar en remojo 48 horas",
            "Cortar 2 hojas de laurel y 3 minis",
            "Poner 200 g de harina a 180º",
        ] {
            assert_eq!(step(text, None).times(), [0; 0], "{text}");
        }
    }

    #[test]
    fn the_time_written_down_in_the_step_wins() {
        assert_eq!(step("Cocer 10 minutos", Some(90)).times(), [90]);
    }

    fn kitchen() -> Kitchen {
        Kitchen::new(Arc::new(Store::in_memory().unwrap()))
    }

    fn recipe(id: &str, version: u32) -> RecipeSummary {
        let mut recipe = whole(id);
        recipe["version"] = version.into();
        serde_json::from_value(recipe).unwrap()
    }

    fn done(ids: &[&str]) -> Progress {
        Progress { done: ids.iter().map(ToString::to_string).collect(), ..Default::default() }
    }

    #[test]
    fn progress_belongs_to_a_version_of_the_recipe_and_expires() {
        let kitchen = kitchen();
        kitchen.save_progress(&recipe("a", 1), &Progress { factor: 2.0, ..done(&["i1"]) }, 0).unwrap();
        kitchen.save_progress(&recipe("b", 1), &done(&["i2"]), EXPIRES_MS / 2).unwrap();
        let saved = kitchen.progress(&recipe("a", 1), EXPIRES_MS - 1).unwrap();
        assert_eq!((saved.factor, saved.done), (2.0, done(&["i1"]).done));
        assert_eq!(kitchen.progress(&recipe("a", 2), 1).unwrap(), Progress::default());
        assert_eq!(kitchen.progress(&recipe("a", 1), EXPIRES_MS).unwrap(), Progress::default());
        assert_eq!(kitchen.progress(&recipe("b", 1), EXPIRES_MS).unwrap().done, done(&["i2"]).done);
        // Sin nada marcado y con las raciones de la receta no hay nada que recordar
        kitchen.save_progress(&recipe("b", 1), &Progress::default(), EXPIRES_MS).unwrap();
        assert!(kitchen.recent(EXPIRES_MS).unwrap().is_empty());
    }

    fn timer(step: u32, ends_at: i64) -> StepTimer {
        StepTimer {
            recipe_id: "a".into(),
            title: "Arroz".into(),
            step_id: format!("s{step}"),
            step,
            seconds: 600,
            ends_at,
        }
    }

    #[test]
    fn timers_go_in_the_order_they_end() {
        let mut timers = Timers::default();
        timers.start(timer(1, 900_000));
        timers.start(timer(2, 600_000));
        // El mismo otra vez no es otro más
        timers.start(timer(1, 300_000));
        assert_eq!(timers.all(), [timer(1, 300_000), timer(2, 600_000)]);
        assert!(timers.any_running(599_999));
        assert!(!timers.any_running(600_000));
        timers.stop("s1/600");
        assert_eq!(timers.all(), [timer(2, 600_000)]);
    }

    #[test]
    fn counts_the_seconds_left_upwards() {
        assert_eq!([0, 1, 9_001, 10_000, 99_000].map(|now| timer(1, 10_000).left(now)), [10, 10, 1, 0, 0]);
    }

    #[test]
    fn one_more_minute_counts_from_now_if_it_had_ended() {
        let mut timers = Timers::default();
        timers.start(timer(1, 100_000));
        timers.start(timer(2, 500_000));
        timers.extend("s1/600", 300_000);
        timers.extend("s2/600", 300_000);
        assert_eq!(timers.all(), [timer(1, 360_000), timer(2, 560_000)]);
    }

    #[test]
    fn remembers_the_timers_but_not_the_forgotten_ones() {
        let kitchen = kitchen();
        let mut timers = Timers::default();
        timers.start(timer(1, 0));
        timers.start(timer(2, 1));
        kitchen.save_timers(&timers).unwrap();
        assert_eq!(kitchen.timers(FORGOTTEN_MS).unwrap().all(), [timer(2, 1)]);
        kitchen.0.clear().unwrap();
        assert_eq!(kitchen.timers(0).unwrap(), Timers::default());
    }
}
