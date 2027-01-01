//! Qué recetas se quieren ver.

/// Los órdenes que se ofrecen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Por título o, al buscar, lo que más se parece.
    #[default]
    Title,
    Newest,
    BestRated,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecipeQuery {
    pub text: String,
    /// El `slug` de la categoría.
    pub category: Option<String>,
    /// El `slug` de la etiqueta.
    pub tag: Option<String>,
    pub favorite: bool,
    pub sort: Sort,
}
