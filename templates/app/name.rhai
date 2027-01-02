// Asks for the project's name, and checks it. It runs before cargo-generate
// creates the directory: a name that is refused leaves nothing.

// Why `name` cannot be used, or "". It names a directory and a Cargo package
// as it is, and a chart and a namespace in kebab case: `my_app` gives `my-app`.
fn problem(name) {
    let valid = name != "" && ((name[0] >= 'a' && name[0] <= 'z') || (name[0] >= 'A' && name[0] <= 'Z'));
    for c in name {
        valid = valid
            && ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' || c == '_');
    }
    if !valid {
        return "it needs a letter first, then letters, digits, \"-\" or \"_\", without accents";
    }
    let lower = name.to_lower();
    let kebab = name.to_kebab_case();
    if kebab.len() > 63 {
        return "a Kubernetes namespace has 63 characters at most";
    }
    if lower in ["build", "deps", "examples", "incremental"] || kebab in ["build", "deps", "examples", "incremental"] {
        return "Cargo keeps this name for its own directories";
    }
    if kebab in ["default", "kube-system", "kube-public", "kube-node-lease"] {
        return "this namespace belongs to Kubernetes";
    }
    let device = lower.len() == 4 && lower[3] >= '1' && lower[3] <= '9' && lower.sub_string(0, 3) in ["com", "lpt"];
    if device || lower in ["con", "prn", "aux", "nul"] {
        return "Windows reserves this name";
    }
    ""
}

let name = if variable::is_set("project-name") { variable::get("project-name") } else { "" };
if name != "" {
    let reason = problem(name);
    if reason != "" {
        abort(`"${name}" cannot name the project: ${reason}`);
    }
}
while name == "" {
    let answer = variable::prompt("Project name");
    let reason = problem(answer);
    if reason == "" {
        name = answer;
    } else {
        print(`"${answer}" cannot name the project: ${reason}`);
    }
}
variable::set("project-name", name);
variable::set("checked_name", name);
