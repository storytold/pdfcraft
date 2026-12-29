//! `text_translate` where the environment names a proxy.

use std::net::TcpListener;
use std::process::Command;

#[test]
fn text_for_a_model_on_this_computer_never_goes_to_a_proxy() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    // Nothing listens at the model's address: only where the request goes matters.
    let model = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let run = |no_proxy: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli"));
        for name in ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "no_proxy"] {
            command.env_remove(name);
        }
        command.env("http_proxy", format!("http://{}", proxy.local_addr().unwrap())).env("NO_PROXY", no_proxy);
        command.args(["run", "text_translate", "text=private", "to=bn", "model=m"]).arg(format!("address=http://{model}"));
        String::from_utf8_lossy(&command.output().unwrap().stderr).into_owned()
    };
    let refused = run("");
    assert!(refused.contains("NO_PROXY"), "{refused}");
    let direct = run("127.0.0.1");
    assert!(direct.contains("doesn't answer"), "{direct}");
    assert!(proxy.accept().is_err(), "nothing reached the proxy");
}
