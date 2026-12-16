import {useState} from 'react'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Spinner} from '@/components/ui/spinner'
import {api} from '@/lib/api'
import {tr, useI18n} from '@/lib/i18n'

const ERRORS: Record<string, [string, string]> = {
  aiBusy: ['已有请求在进行中。', 'Another request is already in progress.'],
  aiInvalidURL: ['请输入有效的 HTTP/HTTPS API 地址。', 'Please enter a valid HTTP/HTTPS API URL.'],
  aiKeyForNewProvider: ['切换到其他服务时请明确填写密钥。', 'Please provide an API key when switching providers.'],
  aiInvalidModels: ['服务返回的模型列表格式无效。', 'Invalid model list format returned by provider.'],
  aiModelRequired: ['请先填写或选择模型。', 'Please enter or select a model first.'],
  aiUnauthorized: ['服务拒绝了密钥或权限。', 'Provider rejected the API key or permissions.'],
  aiEndpointMissing: ['服务接口未找到，请检查地址。', 'Endpoint not found. Please check the API URL.'],
  aiRateLimited: ['服务触发了限流。', 'Provider rate limit exceeded.'],
  aiRequestRejected: ['服务拒绝了请求格式。', 'Provider rejected the request format.'],
  aiConnectionFailed: ['无法连接服务。', 'Unable to connect to the provider.'],
}

export function AITools({token, url, model, onModel}: {
  token: string
  url: string
  model: string
  onModel: (model: string) => void
}) {
  const {t} = useI18n()
  const [models, setModels] = useState<string[]>([])
  const [busy, setBusy] = useState<'' | 'models' | 'test'>('')
  const [result, setResult] = useState('')
  const [error, setError] = useState('')

  const mapError = (code?: string) => {
    const pair = ERRORS[code || '']
    return pair ? tr(pair[0], pair[1]) : tr('请求失败。', 'Request failed.')
  }

  const readModels = async () => {
    setBusy('models')
    setError('')
    setResult('')
    try {
      const data = await api.aiModels(token, {url})
      setModels(data.models)
      setResult(t('已读取 {n} 个模型。', 'Loaded {n} models.', {n: data.models.length}))
    } catch (e) {
      const code = (e as {code?: string}).code
      setError(mapError(code))
    } finally {
      setBusy('')
    }
  }

  const test = async () => {
    setBusy('test')
    setError('')
    setResult('')
    try {
      const data = await api.aiTest(token, {url, model})
      setResult(data.ok ? (data.emptyReply ? t('已连接，但模型未返回文本。', 'Connected, but the model returned empty text.') : t('测试成功。', 'Test succeeded.')) : t('测试未通过。', 'Test failed.'))
    } catch (e) {
      const code = (e as {code?: string}).code
      setError(mapError(code))
    } finally {
      setBusy('')
    }
  }

  return (
    <div className="flex flex-col gap-3 rounded-xl border border-border/70 bg-background/45 p-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-sm font-medium">{t('连接测试', 'Connection Test')}</span>
        <Button variant="outline" size="sm" onClick={readModels} disabled={busy !== ''}>
          {busy === 'models' && <Spinner />} {t('读取模型列表', 'Fetch Models')}
        </Button>
        <Button variant="outline" size="sm" onClick={test} disabled={busy !== ''}>
          {busy === 'test' && <Spinner />} {t('测试当前模型', 'Test Model')}
        </Button>
      </div>

      {models.length > 0 && (
        <div className="flex flex-col gap-1">
          <span className="text-xs text-muted-foreground">{t('模型列表（点击填入名称）：', 'Models (click to select):')}</span>
          <div className="flex flex-wrap gap-1">
            {models.slice(0, 50).map(name => (
              <Badge key={name} variant="secondary" className="cursor-pointer" onClick={() => onModel(name)}>
                {name}
              </Badge>
            ))}
          </div>
        </div>
      )}

      {result && <p className="text-sm text-muted-foreground">{result}</p>}
      {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
    </div>
  )
}
