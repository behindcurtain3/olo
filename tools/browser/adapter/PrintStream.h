#pragma once

#include <core/SkStream.h>
#include <memory>

namespace Compositor {

std::unique_ptr<SkWStream> browser_pdf_stream(int, bool&);

}
