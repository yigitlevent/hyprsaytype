//! Prints the languages in a model, for catalog/update. Fails if the model doesn't load.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [vad, model] = &args[..] else { panic!("langs <silero_vad.onnx> <model.tzf>") };
    let models = tinyasr::Models::load_file(model, vad).unwrap_or_else(|e| panic!("{model}: {e}"));
    println!("{}", models.langs().join(","));
}
