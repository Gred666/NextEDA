#![cfg(target_arch = "wasm32")]
mod rules;

wit_bindgen::generate!({
    inline: "package nexteda:sample@1.0.0;
        world dfm { export evaluate: func(rows: list<tuple<u32, s64, s64, s64>>) -> list<u8>; }",
});

struct Sample;
impl Guest for Sample {
    fn evaluate(rows: Vec<rules::Row>) -> Vec<u8> {
        rules::evaluate(&rows)
    }
}
export!(Sample);
