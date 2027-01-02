# {{project-name}}

The Kubernetes manifests of `{{project-name}}`, written in Rust with [cdk8s-rs](https://github.com/cdk8s-rs/cdk8s-rs).

## Start

You need Rust 1.89 or later. From this directory:

```bash
cargo run     # writes dist/{{project-name | kebab_case}}.yaml
cargo test
```

Then apply the result with the tool you use. With kubectl:

```bash
kubectl create namespace {{project-name | kebab_case}}     # if it does not exist
kubectl apply -f dist/
kubectl -n {{project-name | kebab_case}} port-forward svc/{% assign name = project-name | kebab_case %}{% if name.size > 59 %}<name of the Service in dist/>{% else %}{{name}}-web{% endif %} 8080:80
```

<http://localhost:8080> answers with the details of your request.

To deploy to another namespace, change `NAMESPACE` in `src/main.rs`, and the commands above.

## What is where

| File | What it holds |
|---|---|
| `src/main.rs` | The application: its name, its namespace, its chart, and a test |
| `src/web_service.rs` | `WebService`, a reusable construct: a Deployment, its ServiceAccount and its Service |
| `dist/` | The manifests. `cargo run` writes this directory: do not edit it |

## Next steps

**Use your own image.** Change the image and its port in `src/main.rs`. `WebService` runs it without privileges, as user
65532, with a read-only file system, and waits for `/` to answer. If yours needs something else, change
`src/web_service.rs`: this file is yours.

**Add a second service.** In `src/main.rs`, replace `chart.construct(…);` with:

```rust
    let api = chart.construct(
        "api",
        WebService::new("traefik/whoami:v1.12.0", 8080).env("WHOAMI_PORT_NUMBER", "8080"),
    );
    chart.construct(
        "web",
        WebService::new("traefik/whoami:v1.12.0", 8080)
            .replicas(2)
            .env("WHOAMI_PORT_NUMBER", "8080")
            .env("API_URL", &format!("http://{}", api.name())),
    );
```

`api` refers to the Service of the first one. Its name is not written twice, so it cannot be wrong.

**Go further.** The [tutorial](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/docs/tutorial/README.md) continues with
types generated from a CRD, existing YAML and Helm charts.

## With Git

Commit `dist/` and `Cargo.lock`: a review then shows what changes in the cluster. If you prefer not to commit `dist/`,
add it to `.gitignore`.

**After a merge or a rebase**, write `dist/` again, even without a conflict: Git cannot know what the program would
write. Resolve the conflicts of the other files, leave those of `dist/`, and run:

```bash
rm -r dist
cargo run
git add dist/
```

Then finish the merge, or commit. Keep your own files out of `dist/`: these commands delete them.

**In your CI**, this fails when `dist/` is not up to date:
`cargo run --locked && test -z "$(git status --porcelain dist/)"`. Run it on your main branch too: two branches can be
correct, and their merge wrong.

## Good to know

- Never put a secret in the program: it would be readable in `dist/`. Refer to a Secret that exists in the cluster.
- `Cargo.toml` selects the version of Kubernetes, and says which versions go together.

## License

These files come from the template of cdk8s-rs. Do what you want with them, without attribution: they are under the
[0BSD license](https://github.com/cdk8s-rs/cdk8s-rs/blob/main/templates/app/LICENSE).
