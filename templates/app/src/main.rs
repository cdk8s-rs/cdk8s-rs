//! The Kubernetes manifests of `{{project-name}}`: `cargo run` writes them to `dist/`.

mod web_service;

use std::process::ExitCode;

use cdk8s_core::{App, Chart, Layout};

use crate::web_service::WebService;

const NAME: &str = "{{project-name | kebab_case}}";
const NAMESPACE: &str = "{{project-name | kebab_case}}";

fn main() -> ExitCode {
    match app().synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("dist/{}", manifest.path.display());
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The whole application: its charts, and how they are split into files.
fn app() -> App {
    // A chart is a group of objects. Its namespace and labels go to each of them.
    let mut chart = Chart::new(NAME)
        .namespace(NAMESPACE)
        .label("app.kubernetes.io/part-of", NAME);

    // whoami is a small server that describes the requests it gets. It reads its port from a variable.
    chart.construct(
        "web",
        WebService::new("traefik/whoami:v1.12.0", 8080)
            .replicas(2)
            .env("WHOAMI_PORT_NUMBER", "8080"),
    );

    let mut app = App::new().layout(Layout::FilePerChart);
    app.add(chart);
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Service that selects no pod is valid for Kubernetes, and answers nothing.
    #[test]
    fn the_service_selects_the_pods() {
        // `render` gives the final JSON of every object, without writing a file.
        let objects = app().render().expect("the manifests are valid");
        let json = |kind: &str| {
            objects
                .iter()
                .map(|o| o.object())
                .find(|o| o.kind() == kind)
                .expect(kind)
                .json()
        };

        let selector = &json("Service")["spec"]["selector"];
        assert_eq!(
            selector,
            &json("Deployment")["spec"]["template"]["metadata"]["labels"]
        );
    }
}
