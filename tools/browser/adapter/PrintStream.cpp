// Skia builds without RTTI. Keep its stream subclass in this file so
// the rest of the compositor can keep Ladybird’s compiler options.
#include "PrintStream.h"
#include <cerrno>
#include <poll.h>
#include <sys/socket.h>

namespace Compositor {

class BrowserPDFStream final : public SkWStream {
public:
    BrowserPDFStream(int fd, bool& failed)
        : m_fd(fd)
        , m_failed(failed)
    {
    }

    size_t bytesWritten() const override { return m_written; }

    bool write(void const* data, size_t length) override
    {
        if (m_failed || length > 128 * 1024 * 1024 - m_written)
            return fail();
        auto const* bytes = static_cast<unsigned char const*>(data);
        while (length) {
            auto result = ::send(m_fd, bytes, length, MSG_DONTWAIT | MSG_NOSIGNAL);
            if (result < 0 && errno == EINTR)
                continue;
            if (result < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
                pollfd socket { m_fd, POLLOUT, 0 };
                if (::poll(&socket, 1, 3000) > 0 && (socket.revents & POLLOUT))
                    continue;
            }
            if (result <= 0)
                return fail();
            m_written += result;
            bytes += result;
            length -= result;
        }
        return true;
    }

private:
    bool fail()
    {
        m_failed = true;
        return false;
    }
    int m_fd;
    bool& m_failed;
    size_t m_written { 0 };
};

std::unique_ptr<SkWStream> browser_pdf_stream(int fd, bool& failed)
{
    return std::make_unique<BrowserPDFStream>(fd, failed);
}

}
