#!/bin/sh
# PC versions of Buildroot packages: pins.sh BUILDROOT_DIR
set -eu
cd "$1"

# LLVM only serves to build a tool of Mesa's Intel driver: Debian's, from board/x86/container, not 45 minutes of compiling one.
pc=/usr/lib/x86_64-linux-gnu/pkgconfig:/usr/lib/pkgconfig
sed -i \
	-e '/^HOST_MESA3D_DEPENDENCIES = /,/^$/{s/host-libclc/host-bison/;s/host-llvm/host-flex/;s/host-spirv-tools/host-zlib/}' \
	-e "s|LLVM_CONFIG=\"\$(HOST_DIR)/bin/llvm-config\"|LLVM_CONFIG=/usr/bin/llvm-config-19 PKG_CONFIG_PATH=$pc|" \
	-e 's|^HOST_MESA3D_CONF_OPTS += -Dcpp_rtti=false|HOST_MESA3D_CONF_OPTS += -Dcpp_rtti=true|' \
	package/mesa3d/mesa3d.mk
grep -q llvm-config-19 package/mesa3d/mesa3d.mk
