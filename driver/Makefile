# OMEN Control kernel modules: hp-wmi (fan, profiles, MUX, battery mode) and
# hp-omen-extra (keyboard RGB, lightbar, Windows-key lock).
#
#   make                 build against the running kernel
#   make KDIR=/path      build against another kernel tree
#   make LLVM=1          force a Clang build (auto-detected from /proc/version)

obj-m += hp-wmi.o
obj-m += hp-omen-extra.o

KDIR ?= /lib/modules/$(shell uname -r)/build
PWD  := $(shell pwd)

# Kernels built with Clang (CachyOS, some Arch kernels) must build
# out-of-tree modules with the same toolchain.
LLVM_DETECTED := $(shell grep -qi clang /proc/version 2>/dev/null && echo 1 || echo 0)
LLVM ?= $(LLVM_DETECTED)
ifeq ($(LLVM),1)
KMAKE_FLAGS := LLVM=1
endif

all: modules

modules:
	$(MAKE) $(KMAKE_FLAGS) -C $(KDIR) M=$(PWD) modules

clean:
	$(MAKE) $(KMAKE_FLAGS) -C $(KDIR) M=$(PWD) clean

.PHONY: all modules clean
