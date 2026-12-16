// SPDX-License-Identifier: MIT
#include "config.h"
#include <assert.h>
#include <stdio.h>
#include <sys/uio.h>
#include <pipewire/impl.h>
#include <spa/param/latency-utils.h>
#include "module-raop/rtsp-client.h"
#include "module-rtp/stream.h"

static const char *reply;
static int announce(const char *method, const char *body)
{
	unsigned frames, minimum = 0;
	assert(!strcmp(method, "ANNOUNCE"));
	const char *line = strstr(body, "a=fmtp:96 ");
	assert(line && sscanf(line, "a=fmtp:96 %u", &frames) == 1);
	line = strstr(body, "a=min-latency:");
	if (line)
		assert(sscanf(line, "a=min-latency:%u", &minimum) == 1);
	printf("sdp=%u sdp_min=%u ", frames, minimum);
	return 0;
}
#define pw_rtsp_client_get_local_ip(client, ver, buf, len)                                     \
	(*(ver) = 4, snprintf(buf, len, "192.0.2.2"), 0)
#define pw_rtsp_client_send(client, method, headers, type, body, callback, data)               \
	announce(method, body)
struct impl;
static void record(struct impl *impl);

#define pw_impl_module_get_context(...) NULL
#define pw_context_get_main_loop(...) NULL
#define pw_context_get_timer_queue(...) NULL
#define pw_context_get_object(...) ((struct pw_core *)impl)
#define pw_proxy_add_listener(...) ((void)0)
#define pw_core_add_listener(...) ((void)0)
#define pw_rtsp_client_new(...) ((struct pw_rtsp_client *)impl)
#define pw_rtsp_client_add_listener(...) ((void)0)
#define pw_impl_module_add_listener(...) ((void)0)
#define pw_impl_module_update_properties(...) record(impl)
#define rtp_stream_update_process_latency(stream, info)                                        \
	do {                                                                                   \
		printf("record=%u process=%u\n", impl->latency, (info)->rate);                 \
		return 0;                                                                      \
	} while (0)
#undef pw_log_warn
#define pw_log_warn(...)                                                                       \
	do {                                                                                   \
		fprintf(stderr, __VA_ARGS__);                                                  \
		fputc('\n', stderr);                                                           \
	} while (0)
#include "module-raop-sink.c"

static void record(struct impl *impl)
{
	struct spa_dict_item item = SPA_DICT_ITEM_INIT("Audio-Latency", reply);
	struct spa_dict headers = SPA_DICT_INIT(&item, *reply ? 1 : 0);
	assert(rtsp_do_announce(impl) == 0);
	printf("advertised=%u initial=%s minimum=%u ", impl->psamples,
	       pw_properties_get(impl->stream_props, PW_KEY_NODE_LATENCY), impl->latency);
	assert(rtsp_record_reply(impl, 200, &headers, NULL) == 0);
}

int main(int argc, char **argv)
{
	assert(argc == 3);
	reply = argv[2];
	if (!strcmp(reply, "rtp")) {
		static const struct rtp_stream_events events = {0};
		return !rtp_stream_new(NULL, PW_DIRECTION_INPUT,
				       pw_properties_new_string(argv[1]), &events, NULL);
	}
	return pipewire__module_init(NULL, argv[1]);
}
