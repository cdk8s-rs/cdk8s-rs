use cdk8s_core::{App, Chart, Layout};
use cdk8s_helm::{Cluster, Helm, HelmChart, Hooks};
use k8s_openapi::api::core::v1::ConfigMap;
use serde_json::{Map, Value, json};

fn main() {
    let helm = Helm::new("helm", "4.3.3", Cluster::new("1.33.0")).unwrap();

    let mut chart = Chart::new("shop");

    let values = json!({ "replicas": 2, "message": "hello from Rust" });
    let web = chart.construct(
        "web",
        HelmChart::new(&helm, "charts/web", "shop", values)
            .hooks(Hooks::KeepInstallUpgrade)
            .omit_tests()
            // Another tool manages this ConfigMap: leave the chart's out.
            .exclude::<ConfigMap>("web-config"),
    );

    for object in web.objects().iter() {
        println!("imported: {} {}", object.kind, object.name);
    }
    for omitted in web.omitted() {
        println!("omitted: {:?} {:?} ({:?})", omitted.kind, omitted.name, omitted.reason);
    }

    // Rules over every object of the app, whatever its type and origin.
    let mut app = App::new()
        .layout(Layout::FilePerChart)
        .transform("mirror-images", |object| {
            if !object.is_custom_resource_definition() {
                mirror_images(object.json_mut());
            }
            Ok(())
        })
        .transform("label-jobs", |object| {
            if (object.group(), object.kind()) == ("batch", "Job") {
                object.set_label("example.com/runs", "once");
            }
            Ok(())
        })
        .transform("prefix-names", |object| {
            let name = format!("shop-{}", object.name());
            object.json_mut()["metadata"]["name"] = name.into();
            Ok(())
        });
    app.add(chart);

    match app.synth() {
        Ok(manifests) => {
            for manifest in manifests {
                println!("written: dist/{}", manifest.path.display());
            }
        }
        Err(error) => println!("ERROR: {error}"),
    }
}

/// Every `image` key, at any depth: pulled from the mirror.
fn mirror_images(map: &mut Map<String, Value>) {
    for (key, value) in map.iter_mut() {
        match value {
            Value::String(image) if key == "image" => *image = format!("mirror.example.com/{image}"),
            Value::Object(inner) => mirror_images(inner),
            Value::Array(items) => items.iter_mut().filter_map(Value::as_object_mut).for_each(mirror_images),
            _ => {}
        }
    }
}
