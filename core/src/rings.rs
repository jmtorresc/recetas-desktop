//! Los aros de las portadas dibujadas, iguales que en la web (Web/src/lib/rings.ts) y en Android: salen
//! del identificador, así que cada receta tiene la misma portada en todas las aplicaciones.

use std::f64::consts::TAU;

/// El lienzo en el que están las medidas de los aros.
pub const CANVAS: (f64, f64) = (160.0, 100.0);

const RADII: [f64; 5] = [22.0, 34.0, 48.0, 64.0, 82.0];
const VERTICES: usize = 7;
const WOBBLE: f64 = 0.09;

pub type Point = (f64, f64);

/// Un tramo de curva: dos puntos de control y el final.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    pub control1: Point,
    pub control2: Point,
    pub end: Point,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ring {
    pub start: Point,
    pub curves: Vec<Curve>,
}

/// Números entre 0 y 1 que dependen solo del texto (FNV-1a y mulberry32).
struct Seeded(u32);

impl Seeded {
    fn new(text: &str) -> Self {
        Seeded(text.chars().fold(0x811c_9dc5, |state, c| (state ^ u32::from(c)).wrapping_mul(0x0100_0193)))
    }

    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let state = self.0;
        let mut mixed = (state ^ (state >> 15)).wrapping_mul(1 | state);
        mixed = mixed.wrapping_add((mixed ^ (mixed >> 7)).wrapping_mul(61 | mixed)) ^ mixed;
        f64::from(mixed ^ (mixed >> 14)) / 4_294_967_296.0
    }
}

/// Los cinco aros de la portada de una receta, sobre [`CANVAS`].
pub fn cover_rings(recipe_id: &str) -> Vec<Ring> {
    let mut random = Seeded::new(recipe_id);
    let center = (45.0 + random.next() * 70.0, 36.0 + random.next() * 28.0);
    RADII.iter().map(|radius| ring(&mut random, center, *radius)).collect()
}

fn ring(random: &mut Seeded, center: Point, radius: f64) -> Ring {
    let points: [Point; VERTICES] = std::array::from_fn(|index| {
        let angle = index as f64 / VERTICES as f64 * TAU;
        let distance = radius * (1.0 + (random.next() * 2.0 - 1.0) * WOBBLE);
        (center.0 + angle.cos() * distance, center.1 + angle.sin() * distance)
    });
    // Catmull-Rom: los puntos de control salen de los vecinos y las uniones quedan suaves
    let curves = (0..VERTICES)
        .map(|index| {
            let [before, point, end, after] = [VERTICES - 1, 0, 1, 2].map(|offset| points[(index + offset) % VERTICES]);
            Curve {
                control1: (point.0 + (end.0 - before.0) / 6.0, point.1 + (end.1 - before.1) / 6.0),
                control2: (end.0 - (after.0 - point.0) / 6.0, end.1 - (after.1 - point.1) / 6.0),
                end,
            }
        })
        .collect();
    Ring { start: points[0], curves }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los números son los que da Web/src/lib/rings.ts con el mismo identificador.
    #[test]
    fn covers_are_the_same_as_on_the_web() {
        let mut random = Seeded::new("ñandú 🍲");
        assert!((random.next() - 0.891_912_467_777_729).abs() < 1e-15);
        assert!((random.next() - 0.566_978_624_556_213_6).abs() < 1e-15);

        let ring = cover_rings("01a2a4aa-0000-7000-8000-000000000001").remove(0);
        let near = |a: f64, b: f64| (a - b).abs() < 0.005;
        assert!(near(ring.start.0, 117.86) && near(ring.start.1, 36.85));
        assert!(near(ring.curves[0].control2.0, 113.72) && near(ring.curves[0].end.1, 53.3));
        assert_eq!(ring.curves.len(), 7);
    }
}
