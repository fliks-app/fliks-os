FLIKS_STORAGE_VERSION = 1
FLIKS_STORAGE_SITE = $(FLIKS_STORAGE_PKGDIR)
FLIKS_STORAGE_SITE_METHOD = local
FLIKS_STORAGE_LICENSE = AGPL-3.0-only

# Fixed numbers: files on /data and on the user's disks keep their owner from one version to the next.
define FLIKS_STORAGE_USERS
	- - fliks-media 972 - - - - Reads the disks
	fliks-db 970 fliks-db 970 * - - - Database of the server
	fliks-server 971 fliks-server 971 * - - - Server
	avahi 973 avahi 973 * - - - Announces the server
endef

ifneq ($(and $(FLIKS_STORAGE_BINARY),$(FLIKS_FIND_BINARY)),)
define FLIKS_STORAGE_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(FLIKS_STORAGE_BINARY) $(TARGET_DIR)/usr/libexec/fliks-storage
	$(INSTALL) -D -m 0755 $(FLIKS_FIND_BINARY) $(TARGET_DIR)/usr/libexec/fliks-find
	$(INSTALL) -D -m 0644 $(@D)/dbus.service $(TARGET_DIR)/usr/share/dbus-1/system-services/media.fliks.Storage.service
	$(INSTALL) -D -m 0644 $(@D)/dbus.conf $(TARGET_DIR)/usr/share/dbus-1/system.d/media.fliks.Storage.conf
	$(INSTALL) -D -m 0644 $(@D)/udev.rules $(TARGET_DIR)/usr/lib/udev/rules.d/70-fliks-storage.rules
	$(INSTALL) -D -m 0755 $(@D)/fliks-announce $(TARGET_DIR)/usr/libexec/fliks-announce
	$(INSTALL) -D -m 0755 $(@D)/fliks-server-watch $(TARGET_DIR)/usr/libexec/fliks-server-watch
	$(INSTALL) -D -m 0644 $(@D)/fliks.service.xml $(TARGET_DIR)/etc/avahi/services/fliks.service
endef
define FLIKS_STORAGE_INSTALL_INIT_SYSTEMD
	for u in fliks-storage.service fliks-storage.path media.mount fliks-db.service fliks-db-cut.service fliks-server.service run-hosting.mount hosting.slice fliks-server-update.path fliks-server-update.service fliks-server-watch.service fliks-announce.service fliks-find.socket fliks-find@.service; do \
		$(INSTALL) -D -m 0644 $(@D)/$$u $(TARGET_DIR)/usr/lib/systemd/system/$$u || exit 1; \
	done
endef
else ifneq ($(BR2_PACKAGE_DROPBEAR),y)
define FLIKS_STORAGE_INSTALL_TARGET_CMDS
	echo "release: no storage helper (FLIKS_STORAGE_BINARY) or no search (FLIKS_FIND_BINARY)" >&2; exit 1
endef
endif

$(eval $(generic-package))
