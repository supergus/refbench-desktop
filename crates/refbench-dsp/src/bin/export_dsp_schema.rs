fn main() {
    let schema = refbench_dsp::track_vector_schema();
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}
