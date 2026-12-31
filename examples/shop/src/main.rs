use std::process::ExitCode;

use cdk8s_helm::{Cluster, Helm};

fn main() -> ExitCode {
    // `helm` from PATH, or the executable `HELM` names: exactly Helm 4.3.3.
    let executable = std::env::var_os("HELM").unwrap_or_else(|| "helm".into());
    let helm = match Helm::new(executable, "4.3.3", Cluster::new("1.37.0")) {
        Ok(helm) => helm,
        Err(err) => {
            eprintln!("error: Helm 4.3.3 is needed to render the cache's chart: {err}");
            return ExitCode::FAILURE;
        }
    };
    match shop::app(&helm).synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("dist/{}", manifest.path.display());
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
