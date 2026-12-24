NOTO_THAI_VERSION = 2.002
NOTO_THAI_SITE = https://github.com/notofonts/thai/releases/download/NotoSansThai-v$(NOTO_THAI_VERSION)
NOTO_THAI_SOURCE = NotoSansThai-v$(NOTO_THAI_VERSION).zip
NOTO_THAI_LICENSE = OFL-1.1
NOTO_THAI_LICENSE_FILES = OFL.txt

define NOTO_THAI_EXTRACT_CMDS
	$(UNZIP) $(NOTO_THAI_DL_DIR)/$(NOTO_THAI_SOURCE) -d $(@D)
endef

define NOTO_THAI_INSTALL_TARGET_CMDS
	$(INSTALL) -D -m 0644 $(@D)/NotoSansThai/hinted/ttf/NotoSansThai-Regular.ttf \
		$(TARGET_DIR)/usr/share/fonts/noto-thai/NotoSansThai-Regular.ttf
endef

$(eval $(generic-package))
