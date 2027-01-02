# Carrel top-level build targets.
#
# Everything runs inside the dev container:
#   dev/run.sh --root make image
#   dev/run.sh --root make test-boot
#
# `make test-boot` reuses an existing image; run `make image` first (the gate
# does exactly that).

SHELL := /bin/sh

ROOT       := $(CURDIR)
OUT        := $(ROOT)/out
IMAGE_DIR  := $(OUT)/image
IMAGE      := $(IMAGE_DIR)/carrel.img.raw
BINARIES   := $(ROOT)/target/release
PKG_CACHE  := $(ROOT)/mkosi.cache

# Release keys never live in git.  `make keys` creates the development pair in
# this directory and copies only the public certificate/keyring to image/keys.
CARREL_KEY_DIR ?= $(HOME)/.config/carrel/keys
VERITY_KEY     ?= $(CARREL_KEY_DIR)/verity.key
VERITY_CERT    ?= $(CARREL_KEY_DIR)/verity.crt
UPDATE_SECRET  ?= $(CARREL_KEY_DIR)/update-secret.gpg
UPDATE_PUBKEY  ?= $(ROOT)/image/keys/update-pubring.gpg
# Version of the online-update payloads (out/release/).  It is the version of
# the image just built, so a GitHub Release carries one consistent version.
# The online-update boot test needs a *newer* payload than the image to
# update to: `make release-test` builds that fixture (out/release-test/) and
# never ships.
IMAGE_VERSION  ?= $(shell sed -n 's/^ImageVersion=//p' "$(CURDIR)/image/mkosi.conf")
RELEASE_VERSION ?= $(IMAGE_VERSION)
TEST_RELEASE_VERSION ?= 0.3.2
# The online-update fixture labels its kernel with this version so the boot
# test exercises the kernel transfer and the per-kernel ESP directory even
# when the fixture's real kernel is the image's.  It is test-only; the kernel
# bytes are the image's, and --allow-kernel-change is safe because the
# fixture is applied by 0.2.2+ devices, which all have the kernel transfer.
TEST_RELEASE_KERNEL ?= 6.12.999+deb13-amd64
# A release with a new kernel: RELEASE_FLAGS=--allow-kernel-change (see
# "Kernel and updates" in image/README.md).
RELEASE_FLAGS  ?=
DIST_DIR       := $(OUT)/dist

# Development-only power measurement image (issue #116).  It lives in its own
# output directory, never in out/image or out/dist, and is never read by
# `make release`.  It adds powertop, pciutils and the power-measure tooling
# through a private extra tree, so the default image inputs do not change.
POWER_DEV_DIR       := $(OUT)/power-dev
POWER_DEV_IMAGE_DIR := $(POWER_DEV_DIR)/image
POWER_DEV_ROOTFS    := $(POWER_DEV_DIR)/rootfs
POWER_DEV_PACKAGES  := powertop python3 pciutils usbutils nvme-cli hdparm linux-cpupower

# Where an installed device looks for signed update payloads: the files of the
# newest GitHub Release, fetched by name (SHA256SUMS, SHA256SUMS.gpg and the
# versioned payload files).  GitHub answers with a 302 to
# objects.githubusercontent.com; systemd-sysupdate (libcurl) follows it.
# Override for a private mirror (the directory needs the same flat file set).
CARREL_UPDATE_URL ?= https://github.com/Christian-Gennari/carrel/releases/latest/download/

# The privileged build steps run in the dev container as root.  The public
# targets below run the real work (the _-prefixed targets) and then hand all
# root-owned files back to the host user (dev/chown-outputs), also when the
# work fails, so merged worktrees can be pruned.  `make distclean` removes
# every build output.
GUARD = st=0; $(MAKE) --no-print-directory $(1) || st=$$?; \
	"$(ROOT)/dev/chown-outputs" "$(ROOT)"; exit $$st

.PHONY: image binaries test-boot keys release release-test clean distclean \
	image-power-dev _image _binaries _test-boot _release _release-test \
	_image-power-dev

image binaries test-boot release release-test:
	@$(call GUARD,_$@)

image-power-dev:
	@$(call GUARD,_image-power-dev)

# Generate the development release key pair outside the repository and copy
# the public certificate/keyring into image/keys/.  Set CARREL_FORCE_KEYS=1 to
# replace existing keys (then rebuild and commit the new public files).
keys:
	python3 "$(ROOT)/image/make-keys"

# Build the real shells in the dev container (Rust + the cargo cache are here)
# and let the mkosi build step install them.  Never committed: target/ is
# ignored.  mkosi mounts the repo at $SRCDIR, so the binaries are visible to
# mkosi.build at $SRCDIR/target/release.
_binaries:
	CARGO_TARGET_DIR="$(ROOT)/target" cargo build --release -p carrel-shell -p carreld

_image: _binaries
	@test -f "$(VERITY_KEY)" || { \
		echo "missing $(VERITY_KEY); run 'make keys' first"; exit 1; }
	@test -f "$(VERITY_CERT)" || { \
		echo "missing $(VERITY_CERT); run 'make keys' first"; exit 1; }
	@test -f "$(UPDATE_PUBKEY)" || { \
		echo "missing $(UPDATE_PUBKEY); run 'make keys' first"; exit 1; }
	@set -e; \
	trap 'rm -rf "$(ROOT)/.carrel-keys"' EXIT; \
	mkdir -p "$(IMAGE_DIR)" "$(PKG_CACHE)" "$(ROOT)/.carrel-keys"; \
	install -m 0600 "$(VERITY_KEY)" "$(ROOT)/.carrel-keys/verity.key"; \
	install -m 0644 "$(VERITY_CERT)" "$(ROOT)/.carrel-keys/verity.crt"; \
	CARREL_UPDATE_URL="$(CARREL_UPDATE_URL)" \
	mkosi --directory "$(ROOT)/image" \
	      --build-sources "$(ROOT)" \
	      --output-dir "$(IMAGE_DIR)" \
	      --package-cache-directory "$(PKG_CACHE)" \
	      --verity-key="$(ROOT)/.carrel-keys/verity.key" \
	      --verity-certificate="$(ROOT)/.carrel-keys/verity.crt" \
	      --environment CARREL_VERITY_KEY=.carrel-keys/verity.key \
	      --environment CARREL_VERITY_CERT=.carrel-keys/verity.crt \
	      --environment CARREL_UPDATE_URL="$(CARREL_UPDATE_URL)" \
	      $(if $(CARREL_OAUTH_TOML),--environment CARREL_OAUTH_TOML=$(CARREL_OAUTH_TOML)) \
	      --force build

# Development measurement image for issue #116.  Never shipped: separate
# output directory, private extra tree (tty2 console, VT-switch drop-in and
# power-measure), dev-only packages.  `make image` and `make release` never
# look at this directory or this recipe.
_image-power-dev: _binaries
	@test -f "$(VERITY_KEY)" || { \
		echo "missing $(VERITY_KEY); run 'make keys' first"; exit 1; }
	@test -f "$(VERITY_CERT)" || { \
		echo "missing $(VERITY_CERT); run 'make keys' first"; exit 1; }
	@test -f "$(UPDATE_PUBKEY)" || { \
		echo "missing $(UPDATE_PUBKEY); run 'make keys' first"; exit 1; }
	@set -e; \
	trap 'rm -rf "$(ROOT)/.carrel-keys" "$(POWER_DEV_ROOTFS)"' EXIT; \
	mkdir -p "$(POWER_DEV_IMAGE_DIR)" "$(PKG_CACHE)" "$(ROOT)/.carrel-keys"; \
	rm -rf "$(POWER_DEV_ROOTFS)"; \
	cp -a "$(ROOT)/dev/power/dev-rootfs" "$(POWER_DEV_ROOTFS)"; \
	install -d -m 0755 "$(POWER_DEV_ROOTFS)/usr/lib/carrel"; \
	install -m 0755 "$(ROOT)/dev/power/power-measure" \
		"$(POWER_DEV_ROOTFS)/usr/lib/carrel/power-measure"; \
	install -m 0600 "$(VERITY_KEY)" "$(ROOT)/.carrel-keys/verity.key"; \
	install -m 0644 "$(VERITY_CERT)" "$(ROOT)/.carrel-keys/verity.crt"; \
	CARREL_UPDATE_URL="$(CARREL_UPDATE_URL)" \
	mkosi --directory "$(ROOT)/image" \
	      --build-sources "$(ROOT)" \
	      --output-dir "$(POWER_DEV_IMAGE_DIR)" \
	      --package-cache-directory "$(PKG_CACHE)" \
	      --extra-tree "$(POWER_DEV_ROOTFS)" \
	      $(foreach pkg,$(POWER_DEV_PACKAGES),--package $(pkg)) \
	      --verity-key="$(ROOT)/.carrel-keys/verity.key" \
	      --verity-certificate="$(ROOT)/.carrel-keys/verity.crt" \
	      --environment CARREL_VERITY_KEY=.carrel-keys/verity.key \
	      --environment CARREL_VERITY_CERT=.carrel-keys/verity.crt \
	      --environment CARREL_UPDATE_URL="$(CARREL_UPDATE_URL)" \
	      $(if $(CARREL_OAUTH_TOML),--environment CARREL_OAUTH_TOML=$(CARREL_OAUTH_TOML)) \
	      --force build

_test-boot:
	@if [ ! -f "$(IMAGE)" ]; then \
		echo "image missing, building it first"; \
		$(MAKE) _image; \
	fi
	@if [ ! -f "$(OUT)/release-test/SHA256SUMS.gpg" ]; then \
		echo "online-update test release missing, building it first"; \
		$(MAKE) _release-test; \
	fi
	python3 "$(ROOT)/tests/boot/run.py" --image "$(IMAGE)" \
		--update-dir "$(IMAGE_DIR)/update" --release-dir "$(OUT)/release-test" \
		--out "$(OUT)"

# Build the release from the image just built (`make image` first; the private
# signing key stays outside git):
#   out/release/  signed online-update payloads (SHA256SUMS + .gpg)
#   out/dist/     carrel-<version>.img.xz for users to flash, plus .sha256 and
#                 a detached GPG signature (.asc) by the release key
# Every file name contains the version and both directories are flat: upload
# the files of both to one GitHub Release as they are.
_release:
	python3 "$(ROOT)/image/release.py" --image "$(IMAGE)" \
		--out "$(OUT)/release" --version "$(RELEASE_VERSION)" \
		--verity-key "$(VERITY_KEY)" --verity-cert "$(VERITY_CERT)" \
		--update-secret "$(UPDATE_SECRET)" \
		--dist "$(DIST_DIR)" --image-version "$(IMAGE_VERSION)" $(RELEASE_FLAGS)

# Signed payloads one version above the image, used only by the online-update
# boot test.  Not shipped.
_release-test:
	python3 "$(ROOT)/image/release.py" --image "$(IMAGE)" \
		--out "$(OUT)/release-test" --version "$(TEST_RELEASE_VERSION)" \
		--verity-key "$(VERITY_KEY)" --verity-cert "$(VERITY_CERT)" \
		--update-secret "$(UPDATE_SECRET)" \
		--kernel-version "$(TEST_RELEASE_KERNEL)" --allow-kernel-change

clean:
	rm -rf "$(OUT)" "$(PKG_CACHE)" "$(ROOT)/mkosi.workspace"

# Remove every build output: out/, mkosi cache/output/workspace and target/.
# They are root-owned when a build was interrupted, so the host runs this
# through the dev container.
distclean:
	@if [ -f /.dockerenv ]; then \
		rm -rf "$(OUT)" "$(PKG_CACHE)" "$(ROOT)/mkosi.output" \
			"$(ROOT)/mkosi.workspace" "$(ROOT)/image/mkosi.cache" \
			"$(ROOT)/image/mkosi.output" "$(ROOT)/image/mkosi.workspace" \
			"$(ROOT)/target" "$(ROOT)/.carrel-keys"; \
		"$(ROOT)/dev/chown-outputs" "$(ROOT)"; \
	else \
		"$(ROOT)/dev/run.sh" --root make distclean; \
	fi
