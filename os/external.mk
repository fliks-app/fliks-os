include $(sort $(wildcard $(BR2_EXTERNAL_FLIKS_OS_PATH)/package/*/*.mk))

# A recipe of Buildroot may turn back on what a fragment turns off: the build stops there.
define LINUX_STAYS_CLOSED
	$(BR2_EXTERNAL_FLIKS_OS_PATH)/board/common/check-linux-config.sh $(LINUX_DIR)/.config \
		$(call qstrip,$(BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES))
endef
LINUX_POST_CONFIGURE_HOOKS += LINUX_STAYS_CLOSED
