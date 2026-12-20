//! `bipbridge [serve|check|genkey|qr|browser|shares-mounts|agent-tools|spaces|adopt]` (Python:
//! `python -m bipbridge …`). The commands live in `bipbridge::main_cli`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [command, format] = args.as_slice() {
        if command == "--read-document" {
            std::process::exit(bipbridge::doc_text::worker(format));
        }
    }
    std::process::exit(bipbridge::main_cli::main(args));
}
