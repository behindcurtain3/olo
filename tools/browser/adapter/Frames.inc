// Each presentation has two readers. Hub replaces the front buffer when a
// new frame arrives. Stage can still be reading the previous frame then.
void Connection::relinquish(Page const& page, i32 bitmap_id)
{
    for (auto& entry : m_leases) {
        if (entry.value.installation == page.installation && entry.value.bitmap == bitmap_id) {
            entry.value.replaced = true;
            return;
        }
    }
    async_release_backing_store(page.page_id, bitmap_id);
}

// A quiet article need not repaint when the tab becomes visible. Reattach
// the current front once Stage has finished the previous presentation.
void Connection::redisplay(u64 view, Page& page)
{
    if (auto frame = page.stores.displayed_frame(); frame.has_value() && frame->bitmap_id.has_value())
        publish(view, *frame->bitmap_id, {});
}

void Connection::view_install_backing_stores(u64 view, u64 page_id, Vector<i32> ids, Vector<Gfx::SharedImage> images)
{
    if (ids.is_empty() || ids.size() != images.size()) {
        m_engine.loop.quit(5);
        return;
    }
    auto page = m_pages.get(view);
    if (!page.has_value()) {
        async_release_backing_store(page_id, ids.first());
        return;
    }
    auto& target = *page.value();
    auto front = ids.first();
    if (target.stores.install(move(ids), move(images)).is_error()) {
        async_release_backing_store(page_id, front);
        async_view_set_presents_from_cpu_memory(view, true);
        send_event("fallback"sv, view);
        return;
    }
    target.page_id = page_id;
    target.installation = ++m_installation;
    target.stores.clear_backup();
}

void Connection::view_add_backing_stores(u64 view, Vector<i32> ids, Vector<Gfx::SharedImage> images)
{
    auto page = m_pages.get(view);
    if (!page.has_value())
        return;
    if (ids.size() != images.size() || page.value()->stores.add(move(ids), move(images)).is_error()) {
        async_view_set_presents_from_cpu_memory(view, true);
        send_event("fallback"sv, view);
    }
}

void Connection::view_retire_backing_stores(u64 view, Vector<i32> ids)
{
    if (auto page = m_pages.get(view); page.has_value())
        page.value()->stores.retire(ids);
}

void Connection::view_present_backing_store(u64 view, u64 page_id, i32 bitmap_id, Gfx::IntSize size, double ratio)
{
    auto page = m_pages.get(view);
    if (!page.has_value() || page.value()->page_id != page_id) {
        async_release_backing_store(page_id, bitmap_id);
        return;
    }
    auto result = page.value()->stores.present(bitmap_id, size, ratio);
    relinquish(*page.value(), result.bitmap_id_to_release);
}

void Connection::view_accept_presented_backing_store(u64 view, i32 bitmap_id, Gfx::IntRect damage)
{
    publish(view, bitmap_id, damage);
}

void Connection::view_keep_front_backing_store_as_backup(u64 view)
{
    if (auto page = m_pages.get(view); page.has_value())
        page.value()->stores.keep_front_as_backup();
}

void Connection::view_clear_backup_backing_store(u64 view)
{
    if (auto page = m_pages.get(view); page.has_value())
        page.value()->stores.clear_backup();
}

void Connection::view_clear_backing_stores(u64 view)
{
    if (auto page = m_pages.get(view); page.has_value()) {
        page.value()->stores.clear();
        send_event("clear"sv, view);
    }
}

void Connection::publish(u64 view, i32 id, Gfx::IntRect damage)
{
    auto page = m_pages.get(view);
    if (!page.has_value())
        return;
    auto& target = *page.value();
    if (!target.shown)
        return;
    for (auto const& lease : m_leases) {
        if (lease.value.installation == target.installation && lease.value.bitmap == id) {
            target.redisplay = true;
            return;
        }
    }
    target.redisplay = false;
    auto frame = target.stores.displayed_frame();
    if (!frame.has_value() || frame->bitmap_id != id || !frame->shared_image_buffer)
        return;
    // A print layout or an intermediate resize can replace the front
    // without producing an image Stage can display. If Stage still holds
    // the other store, both are busy. Detach the old image so its Wayland
    // release lets the compositor paint at the requested size.
    if (frame->size != target.viewport) {
        for (auto const& lease : m_leases) {
            if (lease.value.installation == target.installation && lease.value.replaced) {
                send_event("clear"sv, view);
                break;
            }
        }
        return;
    }
    auto const& image = *frame->shared_image_buffer;
    JsonObject event;
    event.set("width"sv, frame->size.width());
    event.set("height"sv, frame->size.height());
    event.set("scale"sv, frame->device_pixel_ratio);
    event.set("page"sv, target.page_id);
    event.set("installation"sv, target.installation);
    event.set("bitmap"sv, id);
    JsonArray rect;
    MUST(rect.append(damage.x()));
    MUST(rect.append(damage.y()));
    MUST(rect.append(damage.width()));
    MUST(rect.append(damage.height()));
    event.set("damage"sv, move(rect));
    Vector<int, 4> files;
    JsonArray planes;
    auto plane = [&](int fd, size_t offset, size_t stride) {
        JsonObject p;
        p.set("offset"sv, offset);
        p.set("stride"sv, stride);
        MUST(planes.append(move(p)));
        files.append(fd);
    };
#ifdef USE_VULKAN_DMABUF_IMAGES
    if (auto const* dma = image.linux_dmabuf_handle()) {
        event.set("fourcc"sv, dma->drm_format);
        event.set("modifier"sv, dma->modifier);
        event.set("storage_width"sv, dma->size.width());
        event.set("storage_height"sv, dma->size.height());
        for (auto const& p : dma->planes) {
            if (p.object_index >= dma->objects.size()) {
                m_engine.loop.quit(5);
                return;
            }
            plane(dma->objects[p.object_index].fd(), p.offset, p.pitch);
        }
    } else
#endif
    if (auto bitmap = image.bitmap_if_present()) {
        if (!bitmap->anonymous_buffer().is_valid() || bitmap->anonymous_buffer().validate_backing_size().is_error()) {
            m_engine.loop.quit(5);
            return;
        }
        event.set("storage_width"sv, bitmap->width());
        event.set("storage_height"sv, bitmap->height());
        event.set("bgra"sv, bitmap->format() == Gfx::BitmapFormat::BGRA8888 || bitmap->format() == Gfx::BitmapFormat::BGRx8888);
        plane(bitmap->anonymous_buffer().fd(), 0, bitmap->pitch());
    }
    if (files.is_empty()) {
        async_view_set_presents_from_cpu_memory(view, true);
        send_event("fallback"sv, view);
        return;
    }
    event.set("planes"sv, move(planes));
    auto lease = ++m_next_lease;
    event.set("lease"sv, lease);
    m_leases.set(lease, { view, target.installation, target.page_id, id, false });
    send_event("frame"sv, view, move(event), files);
}
