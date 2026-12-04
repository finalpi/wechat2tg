import sharp from 'sharp'
import {loadAvatar} from '../webui/avatars'

export const DETAIL_AVATAR_SIZE = 512

/** Render a clean square portrait for Telegram sendPhoto detail cards (no
 * circular white-matte cutout that causes pillarboxed sidebars). */
export async function renderDirectoryAvatar(image: Buffer): Promise<Buffer> {
    const size = DETAIL_AVATAR_SIZE
    return sharp(image, {limitInputPixels: 4000000})
        .rotate()
        .resize(size, size, {fit: 'cover'})
        .flatten({background: '#ffffff'})
        .jpeg({quality: 90, mozjpeg: true})
        .toBuffer()
}

export async function createDirectoryAvatar(url: string): Promise<Buffer> {
    // Reuse the bounded, CDN-allowlisted avatar loader; never publish raw URLs.
    return renderDirectoryAvatar(await loadAvatar(url))
}