/* SPDX-License-Identifier: GPL-2.0-or-later */
/* Exercise the production pasta splice handler with two private loopback
 * pairs. A returned epoll batch stays valid in userspace after epoll_del.
 * No network namespaces, discovery, container or installed service. */
#include "tcp_splice.c"
#include <poll.h>
#include <stdarg.h>

static bool original;
static struct ctx context;
static struct timespec tick = {.tv_sec = 8};
static struct tcp_splice_conn *conn;
static int ep, peer[2], errors, debug_closes;
static const int guard_ms = 3000;
static const unsigned suite_guard_seconds = 30;

void __wrap_flow_log__(const struct flow_common *f, int pri, bool syserr, bool details,
		       enum flow_state state, const char *fmt, ...)
{
	int saved = errno;
	va_list args;
	(void)f;
	(void)details;
	(void)state;
	if (pri <= LOG_WARNING)
		errors++;
	if (syserr && pri == LOG_DEBUG)
		debug_closes++;
	if (pri <= LOG_WARNING || syserr) {
		va_start(args, fmt);
		fprintf(stderr, "level=%d ", pri);
		vfprintf(stderr, fmt, args);
		va_end(args);
		fprintf(stderr, " (%s)\n", syserr ? strerror_(saved) : "");
	}
	errno = saved;
}

static void pair_open(int i)
{
	struct sockaddr_in a = {.sin_family = AF_INET,
				.sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
	socklen_t len = sizeof(a);
	int fd = socket(AF_INET, SOCK_STREAM, 0);
	assert(fd >= 0);
	assert(!bind(fd, (struct sockaddr *)&a, len));
	assert(!listen(fd, 1));
	assert(!getsockname(fd, (struct sockaddr *)&a, &len));
	peer[i] = socket(AF_INET, SOCK_STREAM, 0);
	assert(peer[i] >= 0);
	assert(!connect(peer[i], (struct sockaddr *)&a, len));
	conn->s[i] = accept4(fd, NULL, NULL, SOCK_NONBLOCK);
	assert(conn->s[i] >= 0);
	close(fd);
	assert(!pipe2(conn->pipe[i], O_NONBLOCK));
	assert(!flow_epoll_set(&conn->f, EPOLL_CTL_ADD, EPOLLIN | EPOLLRDHUP, conn->s[i], i));
}

static void begin(void)
{
	ep = epoll_create1(0);
	assert(ep >= 0);
	flow_epollid_register(0, ep);
	conn = &flowtab[0].tcp_splice;
	*conn = (struct tcp_splice_conn){.events = SPLICE_ESTABLISHED,
					 .f = {.type = FLOW_TCP_SPLICE,
					       .state = FLOW_STATE_ACTIVE,
					       .pif = {PIF_HOST, PIF_SPLICE}}};
	context.tcp.pipe_size = 4096;
	errors = debug_closes = 0;
	tick.tv_sec += 8;
	pair_open(0);
	pair_open(1);
}
static void end(void)
{
	assert(conn->flags & CLOSING);
	assert(tcp_splice_flow_defer(conn));
	assert(conn->events == SPLICE_CLOSED);
	for (int i = 0; i < 2; i++) {
		if (peer[i] >= 0)
			close(peer[i]);
		assert(conn->s[i] == -1 && !conn->pending[i]);
	}
	close(ep);
}

static void reset_peer(int side)
{
	const struct linger reset = {1, 0};
	struct pollfd pollfd = {.fd = conn->s[side], .events = POLLERR};
	assert(!setsockopt(peer[side], SOL_SOCKET, SO_LINGER, &reset, sizeof(reset)));
	close(peer[side]);
	peer[side] = -1;
	assert(poll(&pollfd, 1, guard_ms) == 1 && (pollfd.revents & POLLERR));
}
static void event(int side, uint32_t mask)
{
	union epoll_ref ref = {.fd = conn->s[side], .type = EPOLL_TYPE_TCP_SPLICE};
	ref.flowside = flow_sidx(&conn->f, side);
	tcp_splice_sock_handler(&context, ref, mask, &tick);
}
static void batch(int data, int first, int reset)
{
	struct epoll_event events[2];
	begin();
	int source = !reset;
	reset_peer(reset);
	if (data) {
		assert(send(peer[source], "abc", 3, 0) == 3);
	} else {
		assert(!shutdown(peer[source], SHUT_WR));
	}
	struct pollfd ready = {.fd = conn->s[source], .events = POLLIN};
	assert(poll(&ready, 1, guard_ms) == 1);
	assert(epoll_wait(ep, events, 2, guard_ms) == 2);
	/* Pick a legal delivery order independently of ready-list order. */
	union epoll_ref r = {.u64 = events[0].data.u64};
	int pos = r.flowside.sidei == (unsigned)first ? 0 : 1;
	for (int i = 0; i < 2; ++i) {
		struct epoll_event *e = &events[pos ^ i];
		union epoll_ref ref = {.u64 = e->data.u64};
		assert(ref.flowside.sidei == (unsigned)(first ^ i));
		assert(e->events &
		       (ref.flowside.sidei == (unsigned)reset ? EPOLLERR : EPOLLIN));
		tcp_splice_sock_handler(&context, ref, e->events, &tick);
	}
	printf("reset side %d %s first %s: errors=%d queued=%u dbg=%d\n", reset,
	       data ? "data" : "fin", first == reset ? "reset" : "input", errors,
	       conn->pending[source], debug_closes);
	assert(original ? errors > 0 : errors == 0);
	if (!original) {
		assert(debug_closes == (first != reset));
		assert(conn->pending[source] == (first != reset && data ? 3 : 0));
	}
	end();
}
static void half_close(void)
{
	begin();
	for (int i = 0; i < 2; i++) {
		char bytes[4];
		assert(send(peer[i], "abc", 3, 0) == 3);
		assert(!shutdown(peer[i], SHUT_WR));
		struct pollfd p = {.fd = conn->s[i], .events = POLLRDHUP};
		assert(poll(&p, 1, guard_ms) == 1 && (p.revents & POLLRDHUP));
		event(i, EPOLLIN | EPOLLRDHUP);
		assert(recv(peer[!i], bytes, 3, MSG_WAITALL) == 3);
		assert(!memcmp(bytes, "abc", 3));
		assert(!recv(peer[!i], bytes, 1, 0));
		assert(conn->events & FIN_SENT(!i));
		assert(!errors);
	}
	printf("clean half-close: both directions delivered, two FINs\n");
	end();
}
static void crossed(int read_side)
{
	begin();
	if (!read_side)
		assert(send(peer[0], "abc", 3, 0) == 3);
	reset_peer(read_side ? 0 : 1);
	event(0, EPOLLIN);
	printf("reset during %s: errors=%d debug=%d\n", read_side ? "read" : "write", errors,
	       debug_closes);
	assert(errors == (int)original && debug_closes == (int)!original);
	end();
}

static void real_error(void)
{
	begin();
	int saved = conn->pipe[0][1];
	conn->pipe[0][1] = -1;
	event(0, EPOLLIN);
	conn->pipe[0][1] = saved;
	assert(errors == 1 && !debug_closes);
	end();

	/* Unconfirmed ENOTCONN and EPIPE must remain visible. */
	for (int data = 0; data <= 1; data++) {
		int reason;
		socklen_t len = sizeof(reason);
		begin();
		reset_peer(1);
		assert(getsockopt(conn->s[1], SOL_SOCKET, SO_ERROR, &reason, &len) == 0);
		assert(reason == ECONNRESET);
		if (data) {
			assert(send(peer[0], "abc", 3, 0) == 3);
		} else {
			assert(!shutdown(peer[0], SHUT_WR));
		}
		struct pollfd ready = {.fd = conn->s[0], .events = POLLIN};
		assert(poll(&ready, 1, guard_ms) == 1);
		event(0, EPOLLIN);
		assert(errors == 1 && !debug_closes);
		end();
	}
	puts("invalid pipe and unconfirmed failures still reported");
}

static void drain(void)
{
	char bytes[4];
	begin();
	/* Data remaining in the forwarding pipe when the writer wakes up. */
	assert(write(conn->pipe[0][1], "xyz", 3) == 3);
	conn->pending[0] = 3;
	conn_event(conn, OUT_WAIT(1), &tick);
	assert(!shutdown(peer[0], SHUT_WR));
	struct pollfd ready = {.fd = conn->s[0], .events = POLLRDHUP};
	assert(poll(&ready, 1, guard_ms) == 1);
	event(1, EPOLLOUT);
	assert(!conn->pending[0] && !(conn->events & OUT_WAIT(1)));
	assert(recv(peer[1], bytes, 3, MSG_WAITALL) == 3 && !memcmp(bytes, "xyz", 3));
	assert(!recv(peer[1], bytes, 1, 0));
	assert(!shutdown(peer[1], SHUT_WR));
	ready = (struct pollfd){.fd = conn->s[1], .events = POLLRDHUP};
	assert(poll(&ready, 1, guard_ms) == 1);
	event(1, EPOLLIN | EPOLLRDHUP);
	assert(!errors && !debug_closes);
	puts("pending data fully delivered before FIN");
	end();
}

int main(int argc, char **argv)
{
	assert(argc == 2);
	original = !strcmp(argv[1], "original");
	assert(original || !strcmp(argv[1], "candidate"));
	signal(SIGPIPE, SIG_IGN);
	alarm(suite_guard_seconds);
	half_close();
	drain();
	real_error();
	for (int dir = 0; dir < 2; dir++)
		for (int order = 0; order < 2; order++)
			for (int data = 0; data < 2; data++)
				batch(data, order, dir);
	crossed(1);
	crossed(0);
	puts("splice checks passed");
	return 0;
}
