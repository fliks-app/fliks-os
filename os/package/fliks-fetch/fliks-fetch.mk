FLIKS_FETCH_VERSION = 1
FLIKS_FETCH_SITE = $(FLIKS_FETCH_PKGDIR)
FLIKS_FETCH_SITE_METHOD = local
FLIKS_FETCH_LICENSE = AGPL-3.0-only

ifneq ($(FLIKS_FETCH_BINARY),)
define FLIKS_FETCH_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(FLIKS_FETCH_BINARY) $(TARGET_DIR)/usr/libexec/fliks-fetch
	ln -sfn fliks-fetch $(TARGET_DIR)/usr/libexec/fliks-probe
endef
define FLIKS_FETCH_INSTALL_INIT_SYSTEMD
	for u in service timer path; do \
		$(INSTALL) -D -m 0644 $(@D)/fliks-fetch.$$u $(TARGET_DIR)/usr/lib/systemd/system/fliks-fetch.$$u || exit 1; \
	done
endef
else ifneq ($(BR2_PACKAGE_DROPBEAR),y)
# A release box without it would never update again.
define FLIKS_FETCH_INSTALL_TARGET_CMDS
	echo "release: no fetcher (FLIKS_FETCH_BINARY)" >&2; exit 1
endef
endif

$(eval $(generic-package))
