// SPDX-License-Identifier: MIT
#include "config.h"
#include <assert.h>
#include <stdio.h>
#include <pipewire/impl.h>

static struct pw_properties *stream_props;
#define pw_core_get_context(...) NULL
#define pw_context_get_main_loop(...) NULL
#define pw_context_acquire_loop(...) NULL
#define pw_loop_add_timer(...) ((struct spa_source *)impl)
#define pw_stream_new(core, name, props) (stream_props = (props), (struct pw_stream *)impl)
#define pw_stream_add_listener(...) ((void)0)
#define pw_stream_connect(...) inspect(impl)
#define pw_stream_get_name(...) "fixture"
#define pw_filter_new(core, name, props) (pw_properties_free(props), (struct pw_filter *)impl)
#define pw_filter_add_listener(...) ((void)0)
#define pw_filter_connect(...) 0
#undef pw_log_error
#define pw_log_error(...)                                                                      \
	do {                                                                                   \
		fprintf(stderr, __VA_ARGS__);                                                  \
		fputc('\n', stderr);                                                           \
	} while (0)
#undef pw_log_warn
#define pw_log_warn(...)                                                                       \
	do {                                                                                   \
		fprintf(stderr, __VA_ARGS__);                                                  \
		fputc('\n', stderr);                                                           \
	} while (0)
struct impl;
static int inspect(struct impl *impl);
#include "module-rtp/stream.c"

static int inspect(struct impl *impl)
{
	const char *value = pw_properties_get(stream_props, "sess.latency.msec");
	float ms;
	printf("nearest=%u ",
	       msec_to_samples(impl, samples_to_msec(impl, impl->target_buffer)));
	printf("mtu=%u header=%u stride=%u rate=%u payload=%u frames=%u target=%u "
	       "node=%s startup=%" PRIu64 " session=%s parsed=%u\n",
	       impl->mtu, impl->header_size, impl->stride, impl->rate, impl->payload,
	       impl->psamples, impl->target_buffer,
	       pw_properties_get(stream_props, PW_KEY_NODE_LATENCY), impl->process_latency.ns,
	       value ? value : "-", spa_atof(value, &ms) ? msec_to_samples(impl, ms) : 0);
	return 0;
}
