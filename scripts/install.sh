#!/bin/sh
set -eu

REPO="${REX_GRAPPLE_REPO:-PrayagS/rex-grapple}"
VERSION="${REX_GRAPPLE_VERSION:-latest}"
INSTALL_DIR="${REX_GRAPPLE_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/rex/plugins/rex-grapple}"

fail() {
	printf 'rex-grapple: %s\n' "$1" >&2
	exit 1
}

need_cmd() {
	command -v "$1" >/dev/null 2>&1 || fail "required command not found: $1"
}

detect_os() {
	case "$(uname -s)" in
	Darwin) printf 'darwin' ;;
	Linux) printf 'linux' ;;
	*) fail "unsupported OS: $(uname -s) (supported: macOS, Linux)" ;;
	esac
}

detect_arch() {
	case "$(uname -m)" in
	arm64 | aarch64) printf 'arm64' ;;
	x86_64 | amd64) printf 'x86_64' ;;
	*) fail "unsupported architecture: $(uname -m) (supported: arm64, x86_64)" ;;
	esac
}

sha256_file() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$1" | awk '{ print $1 }'
	elif command -v shasum >/dev/null 2>&1; then
		shasum -a 256 "$1" | awk '{ print $1 }'
	else
		fail "need sha256sum or shasum to verify download"
	fi
}

resolve_version() {
	if [ "$VERSION" != "latest" ]; then
		printf '%s' "$VERSION"
		return
	fi
	tag=$(
		curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" |
			sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' |
			head -n 1
	)
	[ -n "$tag" ] || fail "could not resolve latest release for ${REPO}"
	printf '%s' "$tag"
}

main() {
	need_cmd curl
	need_cmd tar

	if [ -d "${INSTALL_DIR}/.git" ]; then
		fail "${INSTALL_DIR} is a git checkout; update it with git pull && mise run install instead"
	fi

	os="$(detect_os)"
	arch="$(detect_arch)"
	tag="$(resolve_version)"
	asset="rex-grapple-${tag}-${os}-${arch}.tar.gz"
	base_url="https://github.com/${REPO}/releases/download/${tag}"

	tmpdir="$(mktemp -d)"
	trap 'rm -rf "$tmpdir"' EXIT INT TERM

	printf 'rex-grapple: fetching %s (%s)\n' "$asset" "$REPO"
	curl -fsSL "${base_url}/${asset}" -o "${tmpdir}/${asset}" ||
		fail "failed to download ${base_url}/${asset}"
	curl -fsSL "${base_url}/SHA256SUMS" -o "${tmpdir}/SHA256SUMS" ||
		fail "failed to download ${base_url}/SHA256SUMS"

	expected="$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1; exit }' "${tmpdir}/SHA256SUMS")"
	[ -n "$expected" ] || fail "no checksum entry for ${asset} in SHA256SUMS"
	actual="$(sha256_file "${tmpdir}/${asset}")"
	[ "$actual" = "$expected" ] ||
		fail "checksum mismatch for ${asset} (expected ${expected}, got ${actual})"

	mkdir -p "${tmpdir}/extract"
	tar -xzf "${tmpdir}/${asset}" -C "${tmpdir}/extract"

	[ -f "${tmpdir}/extract/bin/rex-grapple" ] || fail "archive missing bin/rex-grapple"
	[ -f "${tmpdir}/extract/lua/rex-grapple/init.lua" ] || fail "archive missing lua/rex-grapple/init.lua"

	mkdir -p "${INSTALL_DIR}/bin" "${INSTALL_DIR}/lua/rex-grapple"
	cp "${tmpdir}/extract/bin/rex-grapple" "${INSTALL_DIR}/bin/rex-grapple.tmp"
	chmod 755 "${INSTALL_DIR}/bin/rex-grapple.tmp"
	mv "${INSTALL_DIR}/bin/rex-grapple.tmp" "${INSTALL_DIR}/bin/rex-grapple"
	cp "${tmpdir}/extract/lua/rex-grapple/init.lua" "${INSTALL_DIR}/lua/rex-grapple/init.lua"

	printf '\nrex-grapple %s installed to %s\n\n' "$tag" "$INSTALL_DIR"
	cat <<EOF
Add to your Rex config (~/.config/rex/init.lua):

  local grapple_dir = os.getenv("HOME") .. "/.config/rex/plugins/rex-grapple"
  dofile(grapple_dir .. "/lua/rex-grapple/init.lua").setup({
    keys = {
      hints = "alt+g",
      leap = "alt+shift+g",
      extract = "alt+e",
    },
  })

Then run:

  rex config check
  rex config reload
EOF
}

main "$@"
