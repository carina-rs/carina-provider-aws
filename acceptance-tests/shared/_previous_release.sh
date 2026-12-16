#!/bin/bash
# Previous-release acceptance helpers. carina-provider-awscc keeps a copy of
# this file; the copies must stay in sync. Keep repository paths, crate names,
# and helper output variable names parameterized. Sourcing has no side effects.

source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/_account_creds.sh"

carina_previous_release_enabled() {
    [ "${CARINA_PREVIOUS_RELEASE:-}" = 1 ]
}

# Args: repository
_carina_previous_release_repository_root() {
    local repository="$1" common_dir repository_root

    common_dir=$(git -C "$repository" rev-parse --path-format=absolute --git-common-dir) || return 1
    repository_root=$(cd "$(dirname "$common_dir")" && pwd -P) || return 1
    # Bare repositories and nonstandard Git directories have no main tree here.
    if [ "$(basename "$common_dir")" != .git ] ||
       [ "$(git -C "$repository_root" rev-parse --show-toplevel 2>/dev/null)" != "$repository_root" ]; then
        echo "ERROR: cannot resolve main working tree for repository: $repository" >&2
        return 1
    fi
    printf '%s\n' "$repository_root"
}

# Args: repository tag output_variable
_carina_previous_release_worktree() {
    local repository="$1" tag="$2" output_variable="$3"
    local worktree_path="$repository/.worktrees/prev-release-$tag"
    local expected_commit actual_commit

    expected_commit=$(git -C "$repository" rev-parse --verify "refs/tags/$tag^{commit}") || {
        echo "ERROR: previous release tag not found in $repository: $tag" >&2
        return 1
    }
    if [ -e "$worktree_path" ] || [ -L "$worktree_path" ]; then
        if [ "$(git -C "$worktree_path" rev-parse --show-toplevel 2>/dev/null)" != "$worktree_path" ]; then
            echo "ERROR: previous release path is not its own worktree: $worktree_path" >&2
            return 1
        fi
        actual_commit=$(git -C "$worktree_path" rev-parse HEAD) || return 1
        if [ "$actual_commit" != "$expected_commit" ]; then
            echo "ERROR: previous release worktree has the wrong HEAD: $worktree_path (expected $expected_commit, got $actual_commit)" >&2
            return 1
        fi
    else
        mkdir -p "$repository/.worktrees" || return 1
        git -C "$repository" worktree add --detach "$worktree_path" "$tag" || {
            echo "ERROR: cannot create previous release worktree: $worktree_path" >&2
            return 1
        }
    fi
    printf -v "$output_variable" '%s' "$worktree_path"
}

# Args: repository tag worktree artifact_relative_path output_variable cargo_args...
_carina_previous_release_build() {
    local repository="$1" tag="$2" worktree_path="$3" artifact="$4" output_variable="$5"
    shift 5
    local target_root="${CARINA_PREVIOUS_TARGET_ROOT:-/Volumes/CargoTargets}"
    local target_dir built_file heavy_slot=""

    if [[ "$target_root" != /* ]]; then
        target_root="$(pwd -P)/$target_root"
    fi
    target_dir="$target_root/$(basename "$repository")/prev-release-$tag"
    built_file="$target_dir/$artifact"
    if [ ! -f "$built_file" ]; then
        if command -v heavy-slot >/dev/null 2>&1; then
            heavy_slot=$(command -v heavy-slot)
        else
            heavy_slot="${HOME:-}/.local/bin/heavy-slot"
        fi
        if [ ! -x "$heavy_slot" ]; then
            echo "ERROR: previous release builds require an executable heavy-slot: $heavy_slot" >&2
            return 1
        fi
        if ! (
            cd "$worktree_path" || exit 1
            CARGO_TARGET_DIR="$target_dir" "$heavy_slot" cargo "$@"
        ); then
            echo "ERROR: previous release build failed: $repository $tag" >&2
            return 1
        fi
    fi
    printf -v "$output_variable" '%s' "$built_file"
}

# Args: file executable|readable output_variable [diagnostic_name]
_carina_previous_release_file() {
    local configured_file="$1" access="$2" output_variable="$3"
    local diagnostic_name="${4:-$output_variable}"
    local file_dir

    if [ ! -f "$configured_file" ] ||
       { [ "$access" = executable ] && [ ! -x "$configured_file" ]; } ||
       { [ "$access" = readable ] && [ ! -r "$configured_file" ]; }; then
        echo "ERROR: $diagnostic_name must name an existing $access file: $configured_file" >&2
        return 1
    fi
    file_dir=$(cd "$(dirname "$configured_file")" && pwd -P) || return 1
    printf -v "$output_variable" '%s' "$file_dir/$(basename "$configured_file")"
}

# Refresh tags before selection unless explicitly disabled for offline tests.
# Python 3.11+ supplies the standard-library TOML parser.
# Args: provider_repository provider_crate
carina_previous_release_prepare() {
    if [ "$#" -ne 2 ]; then
        echo "ERROR: carina_previous_release_prepare expects provider_repository and provider_crate" >&2
        return 2
    fi
    local provider_repository carina_repository repository provider_crate="$2"
    local candidate_version="" metadata carina_tag provider_tag provider_version provider_details
    local carina_worktree provider_worktree carina_name=carina
    local previous_bin="${CARINA_PREVIOUS_BIN:-}" previous_wasm="${CARINA_PREVIOUS_PROVIDER_WASM:-}"
    local previous_awscc_wasm="${CARINA_PREVIOUS_AWSCC_WASM:-}"
    local bin_origin="local build" wasm_origin="local build"

    provider_repository=$(_carina_previous_release_repository_root "$1") || return 1
    carina_repository=$(_carina_previous_release_repository_root "${CARINA_REPO:-$(resolve_sibling_base)/$carina_name}") || return 1
    # Validate overrides before doing any worktree or build work.
    if [ -n "$previous_bin" ]; then
        _carina_previous_release_file "$previous_bin" executable previous_bin CARINA_PREVIOUS_BIN || return 1
        bin_origin="prebuilt override"
    fi
    if [ -n "$previous_wasm" ]; then
        _carina_previous_release_file "$previous_wasm" readable previous_wasm CARINA_PREVIOUS_PROVIDER_WASM || return 1
        wasm_origin="prebuilt override"
    fi
    if [ -n "$previous_awscc_wasm" ]; then
        _carina_previous_release_file "$previous_awscc_wasm" readable previous_awscc_wasm CARINA_PREVIOUS_AWSCC_WASM || return 1
    fi
    if [ "${CARINA_PREVIOUS_NO_FETCH:-}" != 1 ]; then
        for repository in "$carina_repository" "$provider_repository"; do
            git -C "$repository" fetch --tags --quiet origin || {
                echo "ERROR: previous release tag fetch failed: $repository" >&2
                return 1
            }
        done
    fi
    if [ -z "${CARINA_PREVIOUS_TAG:-}" ]; then
        candidate_version=$("$CARINA_BIN" --version) || {
            echo "ERROR: cannot read candidate carina version from $CARINA_BIN" >&2
            return 1
        }
    fi

    metadata=$(python3 - "$carina_repository" "$provider_repository" "$candidate_version" \
        "${CARINA_PREVIOUS_TAG:-}" "${CARINA_PREVIOUS_PROVIDER_TAG:-}" "$previous_bin" <<'PY'
import os
import re
import subprocess
import sys
try:
    import tomllib
except ImportError:
    sys.exit("ERROR: previous release selection requires Python 3.11+ (tomllib)")

carina_repo, provider_repo, candidate, carina_tag, provider_tag, previous_bin = sys.argv[1:]

def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], text=True, stderr=subprocess.PIPE).strip()

def manifest(tag):
    return tomllib.loads(git(provider_repo, "show", f"refs/tags/{tag}:Cargo.toml"))

def pinned_commit(data):
    pins = []
    for dependencies in (data.get("workspace", {}).get("dependencies", {}),
                         data.get("dependencies", {}), data.get("dev-dependencies", {}),
                         data.get("build-dependencies", {})):
        for dependency in dependencies.values():
            if isinstance(dependency, dict) and re.search(r"[/:]carina-rs/carina(?:\.git)?/?$", dependency.get("git", "")):
                pins.append(dependency.get("rev", ""))
    if not pins or not all(isinstance(pin, str) and re.fullmatch(r"[0-9a-fA-F]+", pin)
                           and pin.lower() == pins[0].lower() for pin in pins):
        raise ValueError("no pin (missing, non-hex or inconsistent carina revs)")
    try:
        return git(carina_repo, "rev-parse", "--verify", f"{pins[0]}^{{commit}}")
    except subprocess.CalledProcessError:
        raise ValueError(f"pin not found: {pins[0]}") from None

def protocol_source(commit):
    return git(carina_repo, "show", f"{commit}:carina-provider-protocol/src/lib.rs")

def protocol_constant(source, name, maximum=None):
    match = re.search(r"(?m)^\s*pub\s+const\s+" + name + r"\s*:\s*u32\s*=\s*([^;]+);", source)
    if match:
        value = match[1].strip()
        if maximum is not None and value == "PROTOCOL_VERSION":
            return maximum
        literal = re.fullmatch(r"(0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+|[0-9][0-9_]*)(?:u32)?", value)
        if literal:
            digits = literal[1].replace("_", "")
            return int(digits, 0 if digits.startswith(("0x", "0o", "0b")) else 10)
    raise ValueError(f"unparsable {name}")

def protocol_range(commit):
    try:
        source = protocol_source(commit)
        maximum = protocol_constant(source, "PROTOCOL_VERSION")
        minimum = protocol_constant(source, "MIN_SUPPORTED_PROTOCOL_VERSION", maximum)
        if minimum > maximum:
            raise ValueError(f"invalid protocol range {minimum}..{maximum}")
        return minimum, maximum
    except (ValueError, subprocess.CalledProcessError) as error:
        raise ValueError(f"cannot read accepted protocol range for carina {carina_tag} ({commit}): {error}") from None

try:
    if not carina_tag:
        match = re.fullmatch(r"carina\s+\S+\s+\(([0-9a-fA-F]+)(?:-dirty)?(?:\s+[^)]*)?\)", candidate)
        if not match:
            raise ValueError(f"cannot parse candidate carina commit hash: {candidate!r}; "
                             "set CARINA_PREVIOUS_TAG to choose the previous tag explicitly")
        try:
            candidate_commit = git(carina_repo, "rev-parse", "--verify", f"{match[1]}^{{commit}}")
        except subprocess.CalledProcessError:
            raise ValueError(f"candidate carina commit not found in {carina_repo}: {match[1]}") from None
        releases = []
        for tag in git(carina_repo, "tag", "--list").splitlines():
            match = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", tag)
            if not match:
                continue
            tag_commit = git(carina_repo, "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}")
            if tag_commit == candidate_commit:
                continue
            try:
                git(carina_repo, "merge-base", "--is-ancestor", tag_commit, candidate_commit)
            except subprocess.CalledProcessError as error:
                if error.returncode == 1:
                    continue
                raise
            releases.append((tuple(map(int, match.groups())), tag))
        if not releases:
            raise ValueError(f"no previous stable carina tag before candidate commit {candidate_commit} in {carina_repo}")
        carina_tag = max(releases)[1]
    try:
        commit = git(carina_repo, "rev-parse", "--verify", f"refs/tags/{carina_tag}^{{commit}}")
    except subprocess.CalledProcessError:
        raise ValueError(f"previous carina tag not found: {carina_tag}") from None
    if previous_bin:
        version_env = os.environ.copy()
        version_env.pop("AWS_PROFILE", None)
        version_env.pop("AWS_DEFAULT_PROFILE", None)
        version_env["AWS_CONFIG_FILE"] = "/dev/null"
        version_env["AWS_SHARED_CREDENTIALS_FILE"] = "/dev/null"
        reported = subprocess.check_output([previous_bin, "--version"], text=True,
                                           stderr=subprocess.PIPE, env=version_env).strip()
        match = re.match(r"^carina\s+(\S+)(?:\s|$)", reported)
        if not match or match[1] != carina_tag.removeprefix("v"):
            raise ValueError(f"CARINA_PREVIOUS_BIN version does not match selected tag {carina_tag}: {reported!r}")
    details = ""
    if provider_tag:
        # An explicit provider tag is an experimental override of pin resolution.
        data = manifest(provider_tag)
        try:
            pin = pinned_commit(data)
            protocol = protocol_constant(protocol_source(pin), "PROTOCOL_VERSION")
            minimum, maximum = protocol_range(commit)
        except (ValueError, subprocess.CalledProcessError):
            pass
        else:
            details = (f"Previous provider {provider_tag} pins carina {pin[:9]} (protocol {protocol}; "
                       f"carina {carina_tag} accepts {minimum}..{maximum})")
    else:
        minimum, maximum = protocol_range(commit)
        skipped = []
        for tag in git(provider_repo, "tag", "--list", "--sort=-version:refname").splitlines():
            if "-" in tag:
                continue
            try:
                try:
                    data = manifest(tag)
                except (ValueError, subprocess.CalledProcessError):
                    raise ValueError("unparsable root Cargo.toml") from None
                pin = pinned_commit(data)
                try:
                    git(carina_repo, "merge-base", "--is-ancestor", pin, commit)
                except subprocess.CalledProcessError as error:
                    if error.returncode == 1:
                        raise ValueError(f"pin not ancestor: {pin}") from None
                    raise
                try:
                    protocol = protocol_constant(protocol_source(pin), "PROTOCOL_VERSION")
                except (ValueError, subprocess.CalledProcessError):
                    raise ValueError(f"unparsable protocol at carina {pin}") from None
                if not minimum <= protocol <= maximum:
                    raise ValueError(f"protocol {protocol} outside range {minimum}..{maximum}")
            except ValueError as error:
                skipped.append(f"  {tag}: {error}")
                continue
            provider_tag = tag
            details = (f"Previous provider {provider_tag} pins carina {pin[:9]} (protocol {protocol}; "
                       f"carina {carina_tag} accepts {minimum}..{maximum})")
            break
        else:
            raise ValueError(f"no compatible provider tag in {provider_repo} for carina {carina_tag} ({commit}); "
                             f"accepted protocol range {minimum}..{maximum}:\n" + "\n".join(skipped))
    version = data.get("workspace", {}).get("package", {}).get("version") or data.get("package", {}).get("version")
    if not isinstance(version, str) or not version:
        raise ValueError(f"provider tag {provider_tag} has no root Cargo.toml package version")
    print(carina_tag, provider_tag, version, details, sep="\n")
except (OSError, ValueError, subprocess.CalledProcessError) as error:
    print(f"ERROR: previous release selection failed: {error}", file=sys.stderr)
    sys.exit(1)
PY
    ) || return 1
    {
        IFS= read -r carina_tag
        IFS= read -r provider_tag
        IFS= read -r provider_version
        IFS= read -r provider_details || provider_details=""
    } <<< "$metadata"

    if [ -z "$previous_bin" ]; then
        _carina_previous_release_worktree "$carina_repository" "$carina_tag" carina_worktree || return 1
        git -C "$carina_worktree" submodule update --init --recursive || {
            echo "ERROR: previous carina submodule update failed: $carina_tag" >&2
            return 1
        }
        _carina_previous_release_build "$carina_repository" "$carina_tag" "$carina_worktree" \
            "release/$carina_name" previous_bin build --release -p carina-cli || return 1
    fi
    if [ -z "$previous_wasm" ]; then
        _carina_previous_release_worktree "$provider_repository" "$provider_tag" provider_worktree || return 1
        _carina_previous_release_build "$provider_repository" "$provider_tag" "$provider_worktree" \
            "wasm32-wasip2/release/$provider_crate.wasm" previous_wasm \
            build -p "$provider_crate" --target wasm32-wasip2 --release || return 1
    fi
    _carina_previous_release_file "$previous_bin" executable CARINA_PREVIOUS_BIN || return 1
    _carina_previous_release_file "$previous_wasm" readable CARINA_PREVIOUS_PROVIDER_WASM || return 1
    CARINA_PREVIOUS_PROVIDER_VERSION="$provider_version"
    CARINA_PREVIOUS_CARINA_TAG="$carina_tag"
    CARINA_PREVIOUS_PROVIDER_TAG="$provider_tag"
    export CARINA_PREVIOUS_BIN CARINA_PREVIOUS_PROVIDER_WASM CARINA_PREVIOUS_PROVIDER_VERSION
    export CARINA_PREVIOUS_CARINA_TAG CARINA_PREVIOUS_PROVIDER_TAG
    if [ -n "$previous_awscc_wasm" ]; then
        CARINA_PREVIOUS_AWSCC_WASM="$previous_awscc_wasm"
        export CARINA_PREVIOUS_AWSCC_WASM
    fi
    if declare -F export_local_provider_trust >/dev/null; then
        export_local_provider_trust || return 1
    fi
    echo "Previous release: carina $carina_tag ($bin_origin), provider $provider_tag ($wasm_origin)"
    if [ -n "$previous_awscc_wasm" ]; then
        echo "Previous awscc: $CARINA_PREVIOUS_AWSCC_WASM (CARINA_PREVIOUS_AWSCC_WASM)"
    fi
    if [ -n "$provider_details" ]; then
        printf '%s\n' "$provider_details"
    fi
    carina_install_previous_account_creds_shim
}

# Replace only the source/version lines inserted at the start of the provider
# block by _inject_provider_source_filter. An empty awscc version rewrites source only.
# Other sources are untouched.
# Args: work_dir wasm version [provider_name, default aws]
carina_use_provider_build() {
    python3 - "$1" "$2" "$3" "${4:-aws}" <<'PY'
import json
from pathlib import Path
import re
import sys

work_dir, wasm, version, provider = sys.argv[1:]
pattern = r'(^provider ' + re.escape(provider) + r' \{\n)  source = "file://[^"\n]*"'
replacement = "  source = " + json.dumps("file://" + wasm)
if version or provider != "awscc":
    pattern += r'\n  version = "[^"\n]*"'
    replacement += "\n  version = " + json.dumps(version)
pattern = re.compile(pattern, re.MULTILINE)
try:
    replacements = 0
    for path in Path(work_dir).rglob("*.crn"):
        original = path.read_text()
        updated, count = pattern.subn(lambda match: match[1] + replacement, original)
        replacements += count
        if updated != original:
            path.write_text(updated)
    if not replacements:
        raise ValueError(f"no injected source/version lines found for provider {provider} in {work_dir}")
except (OSError, UnicodeError, ValueError) as error:
    print(f"ERROR: cannot switch provider build: {error}", file=sys.stderr)
    sys.exit(1)
PY
}

# Args: work_dir
carina_use_previous_release_providers() {
    local work_dir="$1"
    carina_use_provider_build "$work_dir" "$CARINA_PREVIOUS_PROVIDER_WASM" "$CARINA_PREVIOUS_PROVIDER_VERSION" || return 1
    if grep -rq --include='*.crn' '^provider awscc {' "$work_dir"; then
        if [ -z "${CARINA_PREVIOUS_AWSCC_WASM:-}" ]; then
            echo "ERROR: fixture uses awscc but CARINA_PREVIOUS_AWSCC_WASM is not set; refusing to run the previous carina with the candidate awscc" >&2
            return 1
        fi
        carina_use_provider_build "$work_dir" "$CARINA_PREVIOUS_AWSCC_WASM" "" awscc || return 1
    fi
}

# Args: work_dir
carina_use_candidate_providers() {
    local work_dir="$1"
    carina_use_provider_build "$work_dir" "$_TEST_AWS_WASM" "$PROVIDER_VERSION" || return 1
    if grep -rq --include='*.crn' '^provider awscc {' "$work_dir"; then
        carina_use_provider_build "$work_dir" "$_TEST_AWSCC_WASM" "" awscc || return 1
    fi
}

# Reporting only: the local backend's actual file location was not measured by
# us. Inspect raw files at maxdepth 1; `state show --json` is a different schema.
carina_state_format_version() {
    python3 - "$1" <<'PY' || printf '%s\n' unknown
import json
from pathlib import Path
import sys

def preference(path):
    return (0 if path.name == "carina.state.json" else 1 if path.suffix == ".state"
            else 2 if path.suffix == ".json" else 3, path.name)

try:
    paths = sorted(Path(sys.argv[1]).iterdir(), key=preference)
except OSError:
    paths = []
for path in paths:
    if not path.is_file():
        continue
    try:
        state = json.loads(path.read_text())
    except (OSError, ValueError, UnicodeError):
        continue
    if isinstance(state, dict) and type(state.get("version")) in (int, float) and any(
        key == "resources" or "lineage" in key for key in state
    ):
        print(state["version"])
        break
else:
    print("unknown")
PY
}
