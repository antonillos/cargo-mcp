#!/usr/bin/env bash
set -euo pipefail

script_dir="$(CDPATH= cd -- "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
prefix="${PREFIX:-$HOME/.local}"
bin_dir="${BIN_DIR:-${prefix}/bin}"
share_dir="${SHARE_DIR:-${prefix}/share/antonillos-cargo-mcp}"
target_dir="${script_dir}/target"
binary="antonillos-cargo-mcp"
case "${OSTYPE:-}" in
  msys*|cygwin*) binary="${binary}.exe" ;;
esac
build=true
install_skill=false

while (( $# )); do
  case "$1" in
    --install-skill) install_skill=true ;;
    --no-build) build=false ;;
    -h|--help)
      printf 'Usage: ./install.sh [--no-build] [--install-skill]\nBuild and install the current checkout. --no-build reuses target/release.\nOverrides: PREFIX, BIN_DIR, SHARE_DIR. Default PREFIX: ~/.local.\n'
      exit 0 ;;
    *) printf 'Error: unknown install option: %s\n' "$1" >&2; exit 2 ;;
  esac
  shift
done

source_binary="${target_dir}/release/${binary}"
if [[ "${build}" == true ]]; then
  printf 'Building current antonillos-cargo-mcp sources...\n'
  (cd -- "${script_dir}" && cargo build --locked --release --target-dir "${target_dir}")
else
  printf 'Reusing %s without checking source freshness.\n' "${source_binary}" >&2
fi
if [[ ! -x "${source_binary}" ]]; then
  printf 'Error: expected a native release binary at %s\n' "${source_binary}" >&2
  exit 1
fi

skill_dir="${share_dir}/skills/antonillos-cargo-mcp"
if [[ "${install_skill}" == true ]]; then
  skill_dir="${SKILLS_DIR:-$HOME/.agents/skills}/antonillos-cargo-mcp"
  if [[ -e "$skill_dir" || -L "$skill_dir" ]]; then
    printf 'Refusing to overwrite %s\n' "$skill_dir" >&2
    exit 1
  fi
fi
mkdir -p -- "${bin_dir}" "${skill_dir}"
pending="$(mktemp "${bin_dir}/.${binary}.XXXXXX")"
trap 'rm -f -- "${pending}"' EXIT
install -m 755 -- "${source_binary}" "${pending}"
"${pending}" --help >/dev/null
install -m 644 -- "${script_dir}/skills/antonillos-cargo-mcp/SKILL.md" "${skill_dir}/SKILL.md"
mv -f -- "${pending}" "${bin_dir}/${binary}"
printf 'Installed binary: %s\nInstalled skill: %s\n' "${bin_dir}/${binary}" "${skill_dir}/SKILL.md"
