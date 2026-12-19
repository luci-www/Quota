import { createApp } from 'vue'
import App from './App.vue'
import { start, notify } from './state'
import './style.css'

start()
  .then(() => createApp(App).mount('#app'))
  .catch((error) => {
    notify(error)
    document.getElementById('app')!.textContent = 'Quota 初始化失败，请重新打开应用。'
  })