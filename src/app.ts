import dotenv from 'dotenv'
import {initializeSettings} from './webui/settings-db'
import {safeErrorDetails} from './util/SafeError'
import {databaseErrorHint} from './DatabaseOptions'
import {prepareNodeStartupHandoff} from './util/EngineHandoff'

dotenv.config()
// Run SQLite auto-handoff (Rust -> v6) and acquire the shared consumer lock
// before opening TypeORM, WebMessageStore, or puppet.db.
void prepareNodeStartupHandoff()
    .then(() => initializeSettings())
    .then(() => import('./run'))
    .catch(error => {
        console.error('无法启动配置数据库（旧文件未修改）', databaseErrorHint(error) ?? safeErrorDetails(error))
        process.exitCode = 1
    })