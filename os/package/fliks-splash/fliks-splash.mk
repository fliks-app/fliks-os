FLIKS_SPLASH_VERSION = 1
FLIKS_SPLASH_SITE = $(FLIKS_SPLASH_PKGDIR)
FLIKS_SPLASH_SITE_METHOD = local
FLIKS_SPLASH_LICENSE = AGPL-3.0-only
FLIKS_SPLASH_DEPENDENCIES = host-imagemagick
FLIKS_SPLASH_LOGO = $(BR2_EXTERNAL_FLIKS_OS_PATH)/board/common/logo.png

define FLIKS_SPLASH_BUILD_CMDS
	$(HOST_DIR)/bin/convert $(FLIKS_SPLASH_LOGO) -resize '271x297!' -depth 8 rgba:$(@D)/logo.rgba
	(cd $(@D) && od -An -v -tu1 logo.rgba | sed 's/[0-9][0-9]*/&,/g' > logo.h)
	$(TARGET_CC) $(TARGET_CFLAGS) $(TARGET_LDFLAGS) -o $(@D)/fliks-splash $(@D)/splash.c
endef

define FLIKS_SPLASH_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0755 $(@D)/fliks-splash $(TARGET_DIR)/usr/bin/fliks-splash
endef

$(eval $(generic-package))
