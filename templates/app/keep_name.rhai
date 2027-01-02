// `--define project-name=…`, a values file or the configuration can replace the
// name after its check, once the directory exists. Too late to refuse without
// leaving an empty directory: say it, and keep the name of the directory.
let name = variable::get("checked_name");
let given = variable::get("project-name");
if given != name && given != name.to_kebab_case() {
    // As cargo-generate does: in kebab case, but with --force or in snake case.
    if name != name.to_snake_case() && !env::destination_directory.ends_with(name) {
        name = name.to_kebab_case();
    }
    print(`"${given}" is ignored: the project is named "${name}". To choose the name, use --name.`);
    variable::set("project-name", name);
}
