//! Los modelos, contra el contrato de la API (Api/openapi/v1.json): de cada respuesta se compone un
//! ejemplo con lo mínimo y otro con todo, y los dos se tienen que poder leer.

// clippy.toml solo lo permite dentro de `#[test]`, y aquí todo es de las pruebas
#![allow(clippy::unwrap_used)]

use std::fmt::Debug;

use recetas_core::form::{IngredientRow, MAX_ALT, MAX_PHOTOS, PhotoRow, RecipeBody, RecipeForm, StepRow, new_source};
use recetas_core::model::{
    Account, CATEGORY_ICONS, Category, CategoryChange, Envelope, IngredientList, MAX_NOTES, MAX_RATING, PersonalChange,
    Photo, RecipeChanges, RecipeDetail, RecipeSummary, ServerConfig, Source, Tag, TagChange, Unit,
};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

fn contract() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Api/openapi/v1.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Un valor que cumple el esquema: con todo lo opcional si `whole`, y si no sin nada de ello.
fn example(contract: &Value, schema: &Value, whole: bool) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        return example(contract, contract.pointer(&reference[1..]).unwrap(), whole);
    }
    if let Some(parts) = schema["allOf"].as_array() {
        let mut all = Map::new();
        for part in parts {
            if let Value::Object(fields) = example(contract, part, whole) {
                all.extend(fields);
            }
        }
        return Value::Object(all);
    }
    if let Some(options) = schema["anyOf"].as_array().or(schema["oneOf"].as_array()) {
        let nothing = json!({ "type": "null" });
        if !whole && options.contains(&nothing) {
            return Value::Null;
        }
        return example(contract, options.iter().find(|option| **option != nothing).unwrap(), whole);
    }
    if let Some(value) = schema.get("const").or(schema["enum"].get(0)) {
        return value.clone();
    }
    let kinds: Vec<&str> = match &schema["type"] {
        Value::String(kind) => vec![kind],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => panic!("a schema without type: {schema}"),
    };
    if !whole && kinds.contains(&"null") {
        return Value::Null;
    }
    match *kinds.iter().find(|kind| **kind != "null").unwrap() {
        "object" => {
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            let fields = schema["properties"].as_object().into_iter().flatten();
            let present = fields.filter(|(name, _)| whole || required.contains(&json!(name)));
            present.map(|(name, field)| (name.clone(), example(contract, field, whole))).collect()
        }
        "array" if schema["prefixItems"].is_array() => {
            let items = schema["prefixItems"].as_array().unwrap();
            items.iter().map(|item| example(contract, item, whole)).collect()
        }
        "array" if whole => json!([example(contract, &schema["items"], whole)]),
        "array" => json!([]),
        "integer" => json!(3),
        "number" => json!(4.5),
        "boolean" => json!(true),
        _ => json!("texto"),
    }
}

/// Las dos respuestas de ejemplo de una petición.
fn responses(contract: &Value, method: &str, path: &str) -> [Value; 2] {
    let schema = &contract["paths"][path][method]["responses"]["200"]["content"]["application/json"]["schema"];
    [false, true].map(|whole| example(contract, schema, whole))
}

/// Lee los dos ejemplos. En el completo no puede faltar nada: sería un campo con otro nombre.
fn reads<T: DeserializeOwned + Debug>(what: &str, [least, whole]: [Value; 2]) {
    serde_json::from_value::<T>(least).unwrap_or_else(|e| panic!("{what}, con lo mínimo: {e}"));
    let read = serde_json::from_value::<T>(whole).unwrap_or_else(|e| panic!("{what}, con todo: {e}"));
    let read = format!("{read:?}");
    assert!(!read.contains("None") && !read.contains("[]"), "{what}: el contrato no trae algún campo: {read}");
}

#[test]
fn reads_every_response() {
    let contract = contract();
    let of = |path: &str| responses(&contract, "get", path);
    reads::<Envelope<RecipeChanges>>("cambios", of("/sync"));
    // Las recetas de dentro van sin leer hasta que se guardan: son como la de su dirección
    let one = &contract["components"]["schemas"]["RecipeChanges"]["properties"]["recipes"]["items"];
    let answer = "/paths/~1recipes~1{recipe}/get/responses/200/content/application~1json/schema/properties/data";
    assert_eq!(Some(one), contract.pointer(answer));
    reads::<Envelope<RecipeSummary>>("resumen de una receta", of("/recipes/{recipe}"));
    reads::<Envelope<RecipeDetail>>("receta", of("/recipes/{recipe}"));
    reads::<Envelope<Vec<Unit>>>("unidades", of("/units"));
    reads::<Envelope<Vec<Category>>>("categorías", of("/categories"));
    reads::<Envelope<Vec<Tag>>>("etiquetas", of("/tags"));
    reads::<Envelope<Account>>("cuenta", of("/me"));
    reads::<Envelope<ServerConfig>>("configuración", of("/config"));
    reads::<Envelope<RecipeSummary>>("favorita", responses(&contract, "patch", "/recipes/{recipe}/personal"));
    let uploaded = &contract["paths"]["/images"]["post"]["responses"]["201"]["content"]["application/json"]["schema"];
    reads::<Envelope<Photo>>("foto subida", [false, true].map(|whole| example(&contract, uploaded, whole)));
    reads::<Envelope<RecipeSummary>>("cocinada", responses(&contract, "post", "/recipes/{recipe}/cooked"));
    reads::<Envelope<RecipeSummary>>("no cocinada", responses(&contract, "delete", "/recipes/{recipe}/cooked/{date}"));
    reads::<Envelope<Vec<Source>>>("fuentes", of("/sources"));
    reads::<Envelope<IngredientList>>("lista entendida", responses(&contract, "post", "/ingredients/parse"));
    reads::<Envelope<RecipeDetail>>("receta cambiada", responses(&contract, "patch", "/recipes/{recipe}"));
    reads::<Envelope<RecipeDetail>>("receta recuperada", responses(&contract, "post", "/recipes/{recipe}/restore"));
}

/// Los campos de un cuerpo, y los de las filas de sus listas, tienen que estar en el esquema de la petición.
fn fits(what: &str, body: &Value, schema: &Value) {
    for (name, value) in body.as_object().unwrap() {
        let field = &schema["properties"][name];
        assert!(field.is_object(), "{what}: el contrato no tiene «{name}»");
        for row in value.as_array().into_iter().flatten().filter(|row| row.is_object()) {
            fits(&format!("{what}.{name}"), row, &field["items"]);
        }
    }
}

#[test]
fn sends_what_the_requests_take() {
    let contract = contract();
    let schema = |name: &str| contract["components"]["schemas"][name].clone();
    let request = |method: &str, path: &str| {
        let body = &contract["paths"][path][method]["requestBody"]["content"]["application/json"]["schema"];
        body["$ref"].as_str().map_or(body.clone(), |reference| contract.pointer(&reference[1..]).unwrap().clone())
    };
    let photo: Photo = serde_json::from_value(example(&contract, &schema("Image"), true)).unwrap();
    let form = RecipeForm {
        title: "Pan".into(),
        photos: vec![PhotoRow::of(&photo)],
        tags: vec!["Horno".into()],
        ingredients: vec![IngredientRow::group("Masa"), IngredientRow::line("harina")],
        steps: vec![StepRow::new("Hornear.")],
        ..RecipeForm::default()
    };
    let body = RecipeBody { id: Some("n".into()), version: Some(1), ..form.to_request().body };
    let sent = serde_json::to_value(&body).unwrap();
    assert_eq!(request("post", "/recipes"), schema("RecipeCreate"));
    assert_eq!(request("patch", "/recipes/{recipe}"), schema("RecipeUpdate"));
    // Cada petición lleva lo suyo: el identificador al crear y la versión al cambiar
    let without = |field: &str| {
        let mut sent = sent.clone();
        sent.as_object_mut().unwrap().remove(field);
        sent
    };
    fits("crear", &without("version"), &schema("RecipeCreate"));
    fits("cambiar", &without("id"), &schema("RecipeUpdate"));
    fits("fuente", &serde_json::to_value(new_source("https://example.org/pan")).unwrap(), &request("post", "/sources"));
    assert!(request("post", "/ingredients/parse")["properties"]["text"].is_object());
    // Las fotos: lo que se sube y lo que se pone en la receta
    let upload = &contract["paths"]["/images"]["post"]["requestBody"]["content"]["multipart/form-data"]["schema"];
    let upload =
        upload["$ref"].as_str().map_or(upload.clone(), |reference| contract.pointer(&reference[1..]).unwrap().clone());
    assert!(upload["properties"]["id"].is_object() && upload["properties"]["file"].is_object(), "{upload}");
    let images = &schema("RecipeUpdate")["properties"]["images"];
    assert_eq!(images["maxItems"], json!(MAX_PHOTOS));
    assert_eq!(images["items"]["properties"]["alt"]["maxLength"], json!(MAX_ALT));
    assert_eq!(sent["images"][0]["id"], json!(photo.id));
    let category =
        CategoryChange { name: Some("Pan".into()), icon: Some(Some(CATEGORY_ICONS[0].into())), position: Some(1) };
    let category = serde_json::to_value(category).unwrap();
    fits("categoría nueva", &category, &request("post", "/categories"));
    fits("categoría", &category, &request("patch", "/categories/{category}"));
    // Lo de cada cuenta: lo que se apunta en la copia tiene los campos que devuelve la API
    let mut recipe = json!({ "average_rating": null, "ratings_count": 0, "personal":
        { "is_favorite": false, "rating": null, "notes": null, "last_cooked_on": null, "times_cooked": 0 } });
    let day = PersonalChange::Cooked { day: "2026-12-24".into(), cooked: true };
    for change in
        [PersonalChange::Favorite(true), PersonalChange::Rating(Some(5)), PersonalChange::Notes(Some("x".into())), day]
    {
        change.apply(&mut recipe);
    }
    let personal = &recipe["personal"];
    fits("lo de la cuenta", personal, &schema("RecipePersonal"));
    assert_eq!(personal.as_object().unwrap().len(), schema("RecipePersonal")["properties"].as_object().unwrap().len());
    let annotate = request("patch", "/recipes/{recipe}/personal");
    for field in ["is_favorite", "rating", "notes"] {
        assert!(annotate["properties"][field].is_object(), "el contrato no tiene «{field}»");
    }
    assert_eq!(annotate["properties"]["rating"]["maximum"], json!(MAX_RATING));
    assert_eq!(annotate["properties"]["notes"]["maxLength"], json!(MAX_NOTES));
    assert!(request("post", "/recipes/{recipe}/cooked")["properties"]["date"].is_object());
    assert!(contract["paths"]["/recipes/{recipe}/cooked/{date}"]["delete"].is_object());
    let tag = serde_json::to_value(TagChange { name: "Horno".into() }).unwrap();
    fits("etiqueta nueva", &tag, &request("post", "/tags"));
    fits("etiqueta", &tag, &request("patch", "/tags/{tag}"));
    for path in ["/categories/{category}", "/tags/{tag}"] {
        assert!(contract["paths"][path]["delete"].is_object(), "delete {path}");
    }
    for (method, path) in [("delete", "/recipes/{recipe}"), ("post", "/recipes/{recipe}/restore")] {
        assert!(contract["paths"][path][method].is_object(), "{method} {path}");
    }
}

#[test]
fn asks_with_parameters_that_exist() {
    let contract = contract();
    let parameters = contract["paths"]["/sync"]["get"]["parameters"].as_array().unwrap();
    assert!(parameters.iter().any(|parameter| parameter["name"] == "cursor"));
    // Cuando ya no vale, contesta con un 410
    assert!(contract["paths"]["/sync"]["get"]["responses"]["410"].is_object());
    assert!(contract["paths"]["/me/devices/current"]["delete"].is_object());
}
