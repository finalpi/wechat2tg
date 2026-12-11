import manifest from '../../public/emoji/manifest.json'

export const wechatEmoji = manifest.files.map(file => ({
  name: file.source.replace(/\.webp$/, ''),
  text: `[${file.source.replace(/\.webp$/, '')}]`,
  url: `/emoji/${file.file}`,
}))
export const wechatEmojiByText = new Map(wechatEmoji.map(emoji => [emoji.text, emoji]))
