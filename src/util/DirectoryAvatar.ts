import sharp from 'sharp'
import {loadAvatar} from '../webui/avatars'
import {largeGroupAvatarURL} from './GroupAvatar'

export const DETAIL_AVATAR_SIZE = 640

/** Render a clean HD square portrait for Telegram sendPhoto detail cards (no
 * circular white-matte cutout that causes pillarboxed sidebars). */
export async function renderDirectoryAvatar(image: Buffer): Promise<Buffer> {
    const size = DETAIL_AVATAR_SIZE
    return sharp(image, {limitInputPixels: 4000000})
        .rotate()
        .resize(size, size, {fit: 'cover'})
        .flatten({background: '#ffffff'})
        .jpeg({quality: 92, mozjpeg: true})
        .toBuffer()
}

export async function createDirectoryAvatar(url: string): Promise<Buffer> {
    // Prefer WeChat's original /0 HD avatar URL when available, falling back to
    // the original URL if the CDN does not serve /0 for that asset.
    const hdUrl = largeGroupAvatarURL(url)
    if (hdUrl !== url) {
        try {
            return await renderDirectoryAvatar(await loadAvatar(hdUrl))
        } catch {
            // Fall through to the original URL.
        }
    }
    // Reuse the bounded, CDN-allowlisted avatar loader; never publish raw URLs.
    return renderDirectoryAvatar(await loadAvatar(url))
}