.DEFAULT_GOAL := help
override CORPLINK_CHECK_URL := $(value URL)
export CORPLINK_CHECK_URL
unexport URL

ifeq ($(origin FILE),undefined)
unexport LOCAL_PROXY_PROFILE_FILE
else
override LOCAL_PROXY_PROFILE_FILE := $(value FILE)
export LOCAL_PROXY_PROFILE_FILE
endif
unexport FILE

override group := $(firstword $(MAKECMDGOALS))
actions_colima := start stop
actions_corplink := start stop stop-all auth check logs build rollback
actions_watchdog := enable disable
actions_sing-box := start stop apply check logs tun-check tun-on tun-off proxy-on proxy-off profile connections password trace latency-test speed-test install-helper uninstall-helper
actions_build := app desktop local-dmg dmg
actions_help := all
actions_test := all tun images live updates

ifneq ($(actions_$(group)),)
override action := $(word 2,$(MAKECMDGOALS))
ifneq ($(word 3,$(MAKECMDGOALS)),)
$(error 请每次只指定一个子命令)
endif
ifneq ($(action),)
ifeq ($(filter $(actions_$(group)),$(action)),)
$(error $(group) 可用子命令：$(actions_$(group))。用法见 make $(group))
endif
.PHONY: $(action)
$(action): $(group)
	@:
endif
else ifneq ($(filter colima corplink watchdog sing-box build,$(MAKECMDGOALS)),)
$(error 请将命令组放在首位。完整用法见 make help all)
endif

ifneq ($(filter colima corplink watchdog sing-box build,$(group)),)
.PHONY: $(group)
$(group):
ifeq ($(action),)
	@/bin/bash scripts/help.sh $(group)
else
ifeq ($(group),build)
ifeq ($(action),desktop)
	@/bin/bash scripts/package/desktop-macos.sh
else
	@/bin/bash scripts/package/macos.sh $(action)
endif
else ifeq ($(group),sing-box)
	@/bin/bash scripts/sing-box.sh sing-box $(action)
else
	@/bin/bash scripts/$(group).sh $(action)
endif
endif
endif

.PHONY: help deps status doctor lint test
help:
	@/bin/bash scripts/help.sh $(if $(filter help,$(group)),$(action))
doctor:
	@/bin/bash scripts/sing-box.sh doctor
deps status lint:
	@/bin/bash scripts/$@.sh
test:
	@/bin/bash scripts/test.sh $(if $(filter test,$(group)),$(action))
