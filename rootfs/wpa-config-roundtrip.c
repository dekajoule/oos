// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later
// wpa-config-roundtrip.c - run by rootfs/build-wlan-tools.sh against the wpa_supplicant source it builds: each value
// goes through the string writer of SAVE_CONFIG (cut from wpa_supplicant/config.c, with the build's patch) into a line
// of a file, and back through the reader of wpa_supplicant (wpa_config_get_line, wpa_config_parse_string). Exit 1 and
// the value when one does not come back exactly. Passwords and network names reach that writer (docs/wlan.md 5).
#include "includes.h"
#include "common.h"
#include "utils/config.h"
#include "write_string.inc"

static const char *const values[] = {
	"se\"cr#t p\\ss", "ab\"c#defgh", "ab\"#cdefgh", "ab#cd efgh", "a\"b\"c#d\"e", "#leading", "trailing ", " spaced ",
	"plain password", "OOS-Test", "\"quoted\"", "x\"y z#",
};

int main(void)
{
	int bad = 0;

	for (size_t i = 0; i < sizeof(values) / sizeof(values[0]); i++) {
		const char *v = values[i];
		char *w = wpa_config_write_string((const u8 *) v, strlen(v));
		char buf[512], *pos = NULL, *got = NULL;
		int line = 0;
		size_t len = 0;
		FILE *f = tmpfile();

		if (!w || !f)
			return 2;
		fprintf(f, "\tsae_password=%s\n", w);
		rewind(f);
		if (wpa_config_get_line(buf, sizeof(buf), f, &line, &pos) && strchr(pos, '='))
			got = wpa_config_parse_string(strchr(pos, '=') + 1, &len);
		if (!got || len != strlen(v) || memcmp(got, v, len) != 0) {
			fprintf(stderr, "does not read back: [%s] written as [%s]\n", v, w);
			bad = 1;
		}
		fclose(f);
		os_free(got);
		os_free(w);
	}
	return bad;
}
