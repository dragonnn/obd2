################################################################################
#
# probe-rs
#
################################################################################

PROBE_RS_VERSION = 0.32.0
PROBE_RS_SITE = $(call github,probe-rs,probe-rs,v$(PROBE_RS_VERSION))
PROBE_RS_LICENSE = MIT OR Apache-2.0
PROBE_RS_LICENSE_FILES = LICENSE-MIT LICENSE-APACHE

# The Linux CLI registers the spidev SWD driver by default.
PROBE_RS_CARGO_BUILD_OPTS = --package probe-rs-tools --bin probe-rs
PROBE_RS_CARGO_ENV = CARGO_PROFILE_RELEASE_OPT_LEVEL=s

# Skip cargo install --bins, which would also install the Cargo subcommands.
define PROBE_RS_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 \
		$(@D)/target/$(RUSTC_TARGET_NAME)/$(if $(BR2_ENABLE_DEBUG),debug,release)/probe-rs \
		$(TARGET_DIR)/usr/bin/probe-rs
endef

$(eval $(cargo-package))
