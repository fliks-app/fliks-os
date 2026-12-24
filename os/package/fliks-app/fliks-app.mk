FLIKS_APP_VERSION = 1
FLIKS_APP_SITE = $(FLIKS_APP_PKGDIR)
FLIKS_APP_SITE_METHOD = local
FLIKS_APP_LICENSE = AGPL-3.0-only

define FLIKS_APP_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(if $(FLIKS_APP_BINARY),$(FLIKS_APP_BINARY),$(@D)/placeholder.sh) $(TARGET_DIR)/usr/bin/fliks-tv
	$(if $(FLIKS_LICENSES),$(INSTALL) -D -m 0644 $(FLIKS_LICENSES) $(TARGET_DIR)/usr/share/fliks/licenses.txt)
endef

# Fixed: they own /data/fliks and /data/timesync on the boxes in use, whatever users a later image adds.
define FLIKS_APP_USERS
	fliks 103 fliks 111 * /data/fliks /bin/false video,render,input,audio,bluetooth Fliks
	systemd-timesync 102 systemd-timesync 105 * - - - systemd Time Synchronization
endef

$(eval $(generic-package))
