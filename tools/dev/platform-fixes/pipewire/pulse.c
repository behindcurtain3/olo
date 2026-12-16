// SPDX-License-Identifier: MIT
#include "config.h"
#include <assert.h>
#include <pipewire/pipewire.h>

static int post(struct pw_loop *, spa_invoke_func_t, uint32_t, const void *, size_t, bool,
		void *);
static unsigned warnings;
#undef pw_log_warn
#define pw_log_warn(...)                                                                       \
	do {                                                                                   \
		warnings++;                                                                    \
		printf(__VA_ARGS__);                                                           \
		puts("");                                                                      \
	} while (0)
#define pw_loop_invoke post
#include "module-protocol-pulse/pulse-server.c"
PW_LOG_TOPIC(mod_topic, "mod.protocol-pulse");

static struct process_data pending[16];
static int sent, done, flushed;
static struct impl server;
static struct client client;
static struct stream input;
static struct spa_chunk chunk;
static uint8_t src[64], dst[64], ring[MAXLENGTH], out[512];
static int bytes, blocked;

static int post(struct pw_loop *loop, spa_invoke_func_t fn, uint32_t seq, const void *data,
		size_t size, bool block, void *user)
{
	assert(fn == do_process_done && size == sizeof(*pending) && !block);
	assert(user == &input && sent < 16);
	memcpy(&pending[sent++], data, size);
	return 0;
}

struct pw_buffer *pw_stream_dequeue_buffer(struct pw_stream *stream)
{
	static struct spa_data d = {.data = src, .maxsize = sizeof(src), .chunk = &chunk};
	static struct spa_buffer buf = {.n_datas = 1, .datas = &d};
	static struct pw_buffer b = {.buffer = &buf};
	return &b;
}
int pw_stream_queue_buffer(struct pw_stream *stream, struct pw_buffer *buffer)
{
	return 0;
}
int pw_stream_get_time_n(struct pw_stream *stream, struct pw_time *t, size_t size)
{
	t->now = 100 + sent;
	return 0;
}
struct message *message_alloc(struct impl *impl, uint32_t channel, uint32_t size)
{
	static struct message msg = {.data = dst};
	assert(channel == 7 && size == 16);
	msg.length = size;
	return &msg;
}
int client_queue_message(struct client *c, struct message *msg)
{
	assert(c == &client && bytes + msg->length <= sizeof(out));
	memcpy(out + bytes, msg->data, msg->length);
	bytes += msg->length;
	return 0;
}
int client_flush_messages(struct client *c)
{
	flushed++;
	if (blocked)
		return -EAGAIN;
	spa_list_init(&c->out_messages);
	return 0;
}
/* Playback is outside this fixture. */
int stream_update_minreq(struct stream *s, uint32_t v)
{
	abort();
}
void stream_set_paused(struct stream *s, bool p, const char *why)
{
	abort();
}
int stream_send_underflow(struct stream *s, int64_t o)
{
	abort();
}
int stream_send_started(struct stream *s)
{
	abort();
}
int stream_send_request(struct stream *s)
{
	abort();
}
void sample_spec_silence(const struct sample_spec *s, void *p, size_t n)
{
	abort();
}

static void reset(uint32_t at)
{
	assert(done == sent);
	done = sent = bytes = flushed = blocked = warnings = 0;
	client = (struct client){.impl = &server, .name = "Google Chrome input"};
	spa_list_init(&client.out_messages);
	input = (struct stream){.client = &client,
				.impl = &server,
				.direction = PW_DIRECTION_INPUT,
				.create_tag = SPA_ID_INVALID,
				.frame_size = 4,
				.channel = 7,
				.ss.rate = 48000,
				.buffer = ring,
				.attr = {.fragsize = 16, .maxlength = 64},
				.read_index = at,
				.write_index = at};
	spa_ringbuffer_read_update(&input.ring, at);
	spa_ringbuffer_write_update(&input.ring, at);
}
static void capture(unsigned n, unsigned first)
{
	assert(n <= sizeof(src));
	for (unsigned i = 0; i < n; i++)
		src[i] = i + first;
	chunk.size = n;
	stream_process(&input);
	assert(sent > done && pending[sent - 1].write_inc == n);
}
static void complete(void)
{
	uint32_t index;
	int64_t before = input.write_index;
	assert(done < sent);
	struct process_data *pd = &pending[done++];
	int32_t avail = spa_ringbuffer_get_read_index(&input.ring, &index);
	printf("write_inc=%u read=%u avail=%d\n", pd->write_inc, index, avail);
	assert(!do_process_done(NULL, true, 1, pd, sizeof(*pd), &input));
	assert(input.write_index == before + pd->write_inc && input.timestamp == pd->pwt.now);
}
static void check(int n, int start, int64_t pos, unsigned expected)
{
	uint32_t index;
	assert(spa_ringbuffer_get_read_index(&input.ring, &index) == 0);
	assert(index == (uint32_t)pos && input.read_index == pos && input.write_index == pos);
	assert(bytes == n && warnings == expected);
	for (int i = 0; i < n; i++)
		assert(out[i] == (uint8_t)(start + i));
}
int main(int argc, char **argv)
{
	struct spa_list sibling;
	unsigned stale = argc == 2 && !strcmp(argv[1], "original");
	setbuf(stdout, NULL);
	puts("queued positive writes");
	reset(162109440 - 48);
	capture(16, 0);
	capture(16, 16);
	capture(16, 32);
	complete();
	assert(bytes == 48 && warnings == 0);
	spa_list_append(&client.out_messages, &sibling);
	complete();
	complete();
	assert(flushed == 1);
	check(48, 0, 162109440, 2 * stale);

	puts("zero-sized input");
	capture(0, 0);
	complete();
	check(48, 0, 162109440, 1 + 2 * stale);

	puts("negative availability");
	reset(16);
	spa_ringbuffer_write_update(&input.ring, 8);
	input.write_index = 8;
	capture(4, 0);
	assert(warnings == 1);
	complete();
	assert(warnings == 2 && bytes == 0 && input.read_index == 16 &&
	       input.write_index == 12);

	puts("wrap, incomplete fragment, new data before an older completion");
	reset(UINT32_MAX - 7);
	capture(12, 0);
	complete();
	assert(bytes == 0);
	capture(4, 12);
	capture(16, 16);
	complete();
	assert(bytes == 32);
	capture(16, 32);
	complete();
	assert(bytes == 48);
	complete();
	check(48, 0, (int64_t)UINT32_MAX - 7 + 48, stale);

	puts("backpressure then overrun catch-up");
	reset(0);
	spa_list_append(&client.out_messages, &sibling);
	blocked = 1;
	capture(48, 0);
	complete();
	assert(!bytes && !warnings);
	blocked = 0;
	capture(32, 48);
	complete();
	check(16, 64, 80, 1);
	assert(flushed == 2);
	puts("Pulse checks passed");
}
