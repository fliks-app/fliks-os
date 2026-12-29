FLIKS_FAN_VERSION = 1
FLIKS_FAN_SITE = $(FLIKS_FAN_PKGDIR)
FLIKS_FAN_SITE_METHOD = local
FLIKS_FAN_LICENSE = AGPL-3.0-only
FLIKS_FAN_DEPENDENCIES = host-dtc
# Free on the 40-pin header of every board: 0 to 3 are for HATs and I2C.
FLIKS_FAN_PINS = $(shell seq 4 27)

# No -@: the kernel refuses an overlay that exports a label the board has, as `fan` on a Pi 5.
define FLIKS_FAN_BUILD_CMDS
	for pin in $(FLIKS_FAN_PINS); do \
		sed "s/@PIN@/$$pin/" $(@D)/fan.dts | $(HOST_DIR)/bin/dtc -O dtb -o $(@D)/$$pin.dtbo - || exit 1; \
	done
endef
define FLIKS_FAN_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(@D)/fliks-fan $(TARGET_DIR)/usr/libexec/fliks-fan
	$(INSTALL) -d $(TARGET_DIR)/usr/lib/fliks-fan
	$(INSTALL) -m 0644 $(@D)/*.dtbo $(TARGET_DIR)/usr/lib/fliks-fan/
endef
define FLIKS_FAN_INSTALL_INIT_SYSTEMD
	$(INSTALL) -D -m 0644 $(@D)/fliks-fan.service $(TARGET_DIR)/usr/lib/systemd/system/fliks-fan.service
	$(INSTALL) -D -m 0644 $(@D)/fliks-fan.path $(TARGET_DIR)/usr/lib/systemd/system/fliks-fan.path
endef

$(eval $(generic-package))
